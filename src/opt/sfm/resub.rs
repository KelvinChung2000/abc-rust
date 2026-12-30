//! The resubstitution loop (ABC's `opt/sfm/sfmCore.c`).

use crate::opt::sfm::MfsParams;
use crate::opt::sfm::ntk::{Network, ObjId, Stamps};
use crate::opt::sfm::screen::Screen;
use crate::opt::sfm::sim::Patterns;
use crate::opt::sfm::solve::{Interpolant, WindowSolver};
use crate::opt::sfm::window::{Window, WindowBuilder, WindowLimits};
use crate::sat::{SatSolver, SatVar};
use rayon::prelude::*;
use std::sync::Mutex;

/// Nodes with more fanins are not resubstituted (ABC's `SFM_SUPP_MAX`).
const SUPPORT_MAX: usize = 8;

/// Most nodes guessed at a time, per thread.
const LOOKAHEAD: usize = 4;

/// Pairs are formed of this many first divisors of a window.
pub const PAIR_DIVISORS: usize = 48;

/// Fanin `f` of a node replaced by `new_fanins`, with the new function of the node.
struct Edit {
    f: usize,
    new_fanins: Vec<ObjId>,
    truth: Vec<u64>,
}

/// All that the answer for a node depends on, besides the functions of the window's objects.
#[derive(PartialEq, Eq)]
struct Problem {
    window: Window,
    /// Positions of the node fanins whose only fanout is the pivot.
    critical: Vec<usize>,
    /// Positions of the other fanins; empty with `area_only`.
    removable: Vec<usize>,
}

/// The answer to `problem` on the network as it was after `edits` edits.
struct Guess {
    problem: Option<Problem>,
    edit: Option<Edit>,
    edits: usize,
}

/// The edits applied to the network so far.
struct History {
    edits: usize,
    /// Per object, the number of edits up to the last one that changed its function.
    last_edit: Vec<usize>,
}

/// Port of Sfm_NtkPerform (sfmCore.c). Returns how many nodes changed. The loop commits nodes
/// in ABC's order. When the next node has no current guess, threads guess it and the nodes
/// after it. That batch starts at one node after an edit and doubles while no edit follows.
pub fn perform<S: SatSolver>(
    ntk: &mut Network,
    params: &MfsParams,
    new_solver: &(impl Fn() -> S + Sync),
) -> usize {
    let limits = WindowLimits {
        tfo_levels: params.tfo_levels,
        fanout_max: params.fanout_max,
        window_size_max: params.window_size_max,
        level_max: ntk.max_level() + params.growth_level as i32,
    };
    let nodes: Vec<ObjId> = ntk.nodes().filter(|&n| !ntk.is_fixed(n)).collect();
    let mut guesses: Vec<Option<Guess>> = nodes.iter().map(|_| None).collect();
    let idle: Mutex<Vec<WindowBuilder>> = Mutex::new(Vec::new());
    let mut patterns = Patterns::new(ntk);
    let mut reached = Stamps::new(ntk.obj_count());
    let mut history = History {
        edits: 0,
        last_edit: vec![0; ntk.obj_count()],
    };
    let batch_max = LOOKAHEAD * rayon::current_num_threads();
    let mut batch = 1;
    let mut changed = 0;
    let mut tried = 0;
    for next in 0..nodes.len() {
        let node = nodes[next];
        if !is_tried(ntk, node, params) {
            continue;
        }
        let edits_before = history.edits;
        loop {
            let is_current = |g: &Guess| g.edits == history.edits;
            if !guesses[next].as_ref().is_some_and(is_current) {
                let end = nodes.len().min(next + batch);
                let (snapshot, history, patterns) = (&*ntk, &history, &patterns);
                guesses[next..end]
                    .par_iter_mut()
                    .zip(&nodes[next..end])
                    .with_max_len(1)
                    .filter(|(_, node)| is_tried(snapshot, **node, params))
                    .for_each(|(guess, &node)| {
                        let pooled = idle.lock().expect("no worker panicked").pop();
                        let mut builder =
                            pooled.unwrap_or_else(|| WindowBuilder::new(snapshot.obj_count()));
                        let problem = Problem::new(&mut builder, snapshot, node, params, &limits);
                        idle.lock().expect("no worker panicked").push(builder);
                        let edit = match guess.take() {
                            Some(old) if old.answers(&problem, history) => old.edit,
                            _ => problem
                                .as_ref()
                                .filter(|p| {
                                    Screen::new(snapshot, &p.window, params, patterns, new_solver)
                                        .may_change()
                                })
                                .and_then(|p| node_resub(snapshot, p, params, new_solver)),
                        };
                        *guess = Some(Guess {
                            problem,
                            edit,
                            edits: history.edits,
                        });
                    });
                batch = batch_max.min(2 * batch);
            }
            let guess = guesses[next].take().expect("the batch starts at this node");
            let Some(edit) = guess.edit else { break };
            apply(ntk, node, &edit);
            patterns.update(ntk, node, &mut reached);
            history.edits += 1;
            history.last_edit[node.index()] = history.edits;
            batch = 1;
        }
        changed += usize::from(history.edits > edits_before);
        tried += 1;
        if params.nodes_max.is_some_and(|max| tried >= max) {
            break;
        }
    }
    changed
}

fn is_tried(ntk: &Network, node: ObjId, params: &MfsParams) -> bool {
    let too_deep = params
        .depth_max
        .is_some_and(|max| ntk.level(node) > max as i32);
    !too_deep && ntk.fanin_count(node) <= SUPPORT_MAX
}

impl Guess {
    /// Whether the guess still holds when the node poses `problem` after the edits in `history`.
    fn answers(&self, problem: &Option<Problem>, history: &History) -> bool {
        let functions_kept = |p: &Problem| {
            let objects = &p.window.order;
            objects
                .iter()
                .all(|o| history.last_edit[o.index()] <= self.edits)
        };
        self.problem == *problem && problem.as_ref().is_none_or(functions_kept)
    }
}

impl Problem {
    /// The window and fanins to try at `node`, or `None` when there is nothing to try.
    fn new(
        builder: &mut WindowBuilder,
        ntk: &Network,
        node: ObjId,
        params: &MfsParams,
        limits: &WindowLimits,
    ) -> Option<Problem> {
        // Without fanins nothing can be tried; ABC builds the window anyway, and for nodes
        // deleted earlier it reads their stale CNF out of bounds.
        if ntk.fanin_count(node) == 0 {
            return None;
        }
        let window = builder.create(ntk, node, limits)?;
        let (critical, mut removable): (Vec<usize>, Vec<usize>) =
            (0..ntk.fanin_count(node)).partition(|&f| is_critical(ntk, ntk.fanins(node)[f]));
        if params.area_only {
            removable.clear();
        }
        Some(Problem {
            window,
            critical,
            removable,
        })
    }
}

/// Whether dropping `fanin` from its fanout removes a node.
pub fn is_critical(ntk: &Network, fanin: ObjId) -> bool {
    ntk.is_node(fanin) && ntk.fanout_count(fanin) == 1
}

/// Port of Sfm_NodeResub (sfmCore.c): tries the critical fanins with resubstitution, then
/// the removable ones with removal only.
fn node_resub<S: SatSolver>(
    ntk: &Network,
    problem: &Problem,
    params: &MfsParams,
    new_solver: &impl Fn() -> S,
) -> Option<Edit> {
    let window = &problem.window;
    let mut solver = WindowSolver::new(ntk, window, new_solver(), params.conflict_limit)?;
    let mut first_edit = |fanins: &[usize], remove_only: bool| {
        fanins
            .iter()
            .find_map(|&f| resub_solve(ntk, window, &mut solver, f, remove_only, params))
    };
    first_edit(&problem.critical, false).or_else(|| first_edit(&problem.removable, true))
}

fn apply(ntk: &mut Network, node: ObjId, edit: &Edit) {
    let Edit {
        f,
        new_fanins,
        truth,
    } = edit;
    if new_fanins.len() <= 1 {
        let fanins_before = ntk.fanin_count(node);
        ntk.update(node, *f, new_fanins.first().copied(), truth);
        assert!(
            ntk.fanin_count(node) <= fanins_before,
            "resubstitution cannot add fanins"
        );
    } else {
        ntk.update_multi(node, *f, new_fanins, truth);
    }
}

/// Port of Sfm_NodeResubSolve (sfmCore.c): how to drop fanin `f` of the pivot, or replace it
/// by the first divisor that separates every counterexample seen so far.
fn resub_solve<S: SatSolver>(
    ntk: &Network,
    window: &Window,
    solver: &mut WindowSolver<S>,
    f: usize,
    remove_only: bool,
    params: &MfsParams,
) -> Option<Edit> {
    let node = window.pivot;
    assert!(
        ntk.is_node(node) && f < ntk.fanin_count(node),
        "bad resubstitution target"
    );
    solver.reset_cexes();
    let removed = ntk.fanins(node)[f];
    let mut candidates: Vec<SatVar> = ntk
        .fanins(node)
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != f)
        .map(|(_, &fanin)| solver.var(fanin))
        .collect();
    let skip =
        (ntk.is_fixed(removed) && ntk.fanin_count(removed) == 1).then(|| ntk.fanins(removed)[0]);
    let (new_fanins, truth): (Vec<ObjId>, Vec<u64>) = match solver.interpolant(&candidates) {
        Interpolant::Undecided => return None,
        Interpolant::Feasible(truth) => (Vec::new(), truth),
        Interpolant::Infeasible => {
            if remove_only || params.rr_only || window.divs.is_empty() {
                return None;
            }
            let one_div = loop {
                let mask = u64::MAX >> (64 - solver.cex_count());
                let Some(index) = solver
                    .div_cexes()
                    .iter()
                    .zip(&window.divs)
                    .position(|(&sign, &div)| sign == mask && Some(div) != skip)
                else {
                    break None;
                };
                let div = window.divs[index];
                candidates.push(solver.var(div));
                match solver.interpolant(&candidates) {
                    Interpolant::Undecided => return None,
                    Interpolant::Feasible(truth) => break Some((vec![div], truth)),
                    Interpolant::Infeasible => {}
                }
                if solver.cex_count() == 64 {
                    return None;
                }
                candidates.pop();
            };
            if let Some(found) = one_div {
                found
            } else if let Some(max_k) = params.max_lut_size
                && ntk.fanin_count(node) < max_k
                && solver.cex_count() < 64
            {
                // Try 2-divisor replacement to eliminate the single-fanout fanin `removed`.
                let mut tries = 0;
                let div_lim = window.divs.len().min(PAIR_DIVISORS);
                let mut found = None;
                while tries < 8 && solver.cex_count() < 64 {
                    let mask = u64::MAX >> (64 - solver.cex_count());
                    let cexes = solver.div_cexes();
                    let mut pair = None;
                    'search: for i in 0..div_lim {
                        let di = window.divs[i];
                        if Some(di) == skip || ntk.fanins(node).contains(&di) {
                            continue;
                        }
                        let si = cexes[i];
                        for j in i + 1..div_lim {
                            if (si | cexes[j]) == mask {
                                let dj = window.divs[j];
                                if Some(dj) != skip && !ntk.fanins(node).contains(&dj) {
                                    pair = Some((di, dj));
                                    break 'search;
                                }
                            }
                        }
                    }
                    let Some((di, dj)) = pair else {
                        break;
                    };
                    tries += 1;
                    candidates.push(solver.var(di));
                    candidates.push(solver.var(dj));
                    match solver.interpolant(&candidates) {
                        Interpolant::Undecided => return None,
                        Interpolant::Feasible(truth) => {
                            found = Some((vec![di, dj], truth));
                            break;
                        }
                        Interpolant::Infeasible => {
                            candidates.pop();
                            candidates.pop();
                        }
                    }
                }
                found?
            } else {
                return None;
            }
        }
    };
    Some(Edit {
        f,
        new_fanins,
        truth,
    })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::opt::sfm::ntk::random_network;
    use crate::sat::BatSat;

    fn functions(ntk: &Network) -> Vec<(Vec<ObjId>, Vec<u64>)> {
        let objects = (0..ntk.obj_count()).map(ObjId::from_index);
        objects
            .map(|o| (ntk.fanins(o).to_vec(), ntk.truth(o).to_vec()))
            .collect()
    }

    fn perform_without_screen(
        ntk: &mut Network,
        params: &MfsParams,
        limits: &WindowLimits,
    ) -> usize {
        let mut builder = WindowBuilder::new(ntk.obj_count());
        let mut changed = 0;
        for node in ntk.nodes() {
            let mut edits = 0;
            while let Some(p) = Problem::new(&mut builder, ntk, node, params, limits)
                && let Some(edit) = node_resub(ntk, &p, params, &BatSat::default)
            {
                apply(ntk, node, &edit);
                edits += 1;
            }
            changed += usize::from(edits > 0);
        }
        changed
    }

    #[rstest]
    fn perform_equals_the_sequential_loop_without_screen(
        #[values(0, 1, 46, 73, 110, 181, 247, 402)] seed: u32,
        #[values(1, 8)] threads: usize,
    ) {
        let params = MfsParams {
            max_lut_size: Some(4),
            ..MfsParams::default()
        };
        let mut expected = random_network(seed);
        let limits = WindowLimits {
            tfo_levels: params.tfo_levels,
            fanout_max: params.fanout_max,
            window_size_max: params.window_size_max,
            level_max: expected.max_level(),
        };
        let expected_changed = perform_without_screen(&mut expected, &params, &limits);
        assert!(expected_changed > 1, "the network needs several edits");

        let mut ntk = random_network(seed);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let changed = pool.install(|| perform(&mut ntk, &params, &BatSat::default));
        assert_eq!(changed, expected_changed);
        assert_eq!(functions(&ntk), functions(&expected));
    }
}
