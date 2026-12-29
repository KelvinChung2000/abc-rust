//! The resubstitution loop (ABC's `opt/sfm/sfmCore.c`).

use crate::opt::sfm::MfsParams;
use crate::opt::sfm::ntk::{Network, ObjId, Stamps};
use crate::opt::sfm::screen::RemovalScreen;
use crate::opt::sfm::solve::{Interpolant, WindowSolver};
use crate::opt::sfm::window::{Window, WindowBuilder, WindowLimits};
use crate::sat::{SatSolver, SatVar};
use rayon::prelude::*;
use std::collections::VecDeque;
use std::sync::Mutex;

/// Nodes with more fanins are not resubstituted (ABC's `SFM_SUPP_MAX`).
const SUPPORT_MAX: usize = 8;

/// Nodes evaluated ahead of the first uncommitted one, per thread.
const LOOKAHEAD: usize = 4;

/// Fanin `f` of a node replaced by `new_fanins`, with the new function of the node.
struct Edit {
    f: usize,
    new_fanins: Vec<ObjId>,
    truth: Vec<u64>,
}

enum Outcome {
    /// The node is outside the limits of [`MfsParams`].
    NotTried,
    Unchanged,
    Changed(Edit),
}

/// The outcome of a node on the network as it was when `visited` was read.
struct Attempt {
    outcome: Outcome,
    visited: Vec<ObjId>,
}

/// A node not yet committed. `attempt` is `None` when it has to be evaluated.
struct Pending {
    node: ObjId,
    edits: usize,
    attempt: Option<Attempt>,
}

/// Port of Sfm_NtkPerform (sfmCore.c). Returns how many nodes changed. Nodes are evaluated in
/// parallel and committed in order. A commit discards the attempts that read what it changed,
/// so the result is that of the sequential loop.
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
    let mut nodes = ntk.nodes();
    let mut pending: VecDeque<Pending> = VecDeque::new();
    let lookahead = LOOKAHEAD * rayon::current_num_threads();
    let mut stale = Stamps::new(ntk.obj_count());
    let screens: Mutex<Vec<RemovalScreen>> = Mutex::new(Vec::new());
    let mut changed = 0;
    let mut tried = 0;
    loop {
        let missing = lookahead.saturating_sub(pending.len());
        let more = nodes.by_ref().filter(|&n| !ntk.is_fixed(n)).take(missing);
        pending.extend(more.map(|node| Pending {
            node,
            edits: 0,
            attempt: None,
        }));
        if pending.is_empty() {
            return changed;
        }
        let snapshot = &*ntk;
        pending
            .par_iter_mut()
            .with_max_len(1)
            .filter(|p| p.attempt.is_none())
            .for_each_init(
                || WindowBuilder::new(snapshot.obj_count()),
                |builder, p| {
                    let idle = screens.lock().expect("no attempt panicked").pop();
                    let mut screen = idle.unwrap_or_else(|| RemovalScreen::new(snapshot));
                    p.attempt = Some(attempt(
                        snapshot,
                        p,
                        params,
                        &limits,
                        builder,
                        &mut screen,
                        new_solver,
                    ));
                    screens.lock().expect("no attempt panicked").push(screen);
                },
            );
        while let Some(front) = pending.front_mut()
            && let Some(done) = front.attempt.take()
        {
            if let Outcome::Changed(edit) = done.outcome {
                let node = front.node;
                front.edits += 1;
                apply(ntk, node, &edit);
                discard_stale(ntk, &mut stale, &mut pending);
                continue;
            }
            changed += usize::from(front.edits > 0);
            tried += usize::from(front.edits > 0 || matches!(done.outcome, Outcome::Unchanged));
            pending.pop_front();
            if params.nodes_max.is_some_and(|max| tried >= max) {
                return changed;
            }
        }
    }
}

/// Discards the attempts that read an object changed since the last call.
fn discard_stale(ntk: &mut Network, stale: &mut Stamps, pending: &mut VecDeque<Pending>) {
    let changes = ntk.take_changes();
    stale.advance();
    for &node in &changes.levels_r {
        stale.mark(node);
    }
    for p in pending.iter_mut().filter(|p| stale.is_current(p.node)) {
        p.attempt = None;
    }
    stale.advance();
    for &object in &changes.objects {
        stale.mark(object);
        for &fanin in ntk.fanins(object) {
            stale.mark(fanin);
        }
    }
    for p in pending.iter_mut() {
        if p.attempt
            .as_ref()
            .is_some_and(|a| a.visited.iter().any(|&v| stale.is_current(v)))
        {
            p.attempt = None;
        }
    }
}

fn attempt<S: SatSolver>(
    ntk: &Network,
    pending: &Pending,
    params: &MfsParams,
    limits: &WindowLimits,
    builder: &mut WindowBuilder,
    screen: &mut RemovalScreen,
    new_solver: &impl Fn() -> S,
) -> Attempt {
    let node = pending.node;
    let too_deep = params
        .depth_max
        .is_some_and(|max| ntk.level(node) > max as i32);
    if pending.edits == 0 && (too_deep || ntk.fanin_count(node) > SUPPORT_MAX) {
        return Attempt {
            outcome: Outcome::NotTried,
            visited: vec![node],
        };
    }
    // Without fanins nothing can be tried; ABC builds the window anyway, and for nodes
    // deleted earlier it reads their stale CNF out of bounds.
    if ntk.fanin_count(node) == 0 {
        return Attempt {
            outcome: Outcome::Unchanged,
            visited: vec![node],
        };
    }
    let window = builder.create(ntk, node, limits);
    let edit = window.and_then(|w| node_resub(ntk, &w, params, screen, new_solver));
    Attempt {
        outcome: edit.map_or(Outcome::Unchanged, Outcome::Changed),
        visited: builder.visited().to_vec(),
    }
}

/// Port of Sfm_NodeResub (sfmCore.c): tries the single-fanout node fanins with
/// resubstitution, then (unless `area_only`) the other fanins with removal only. Removals
/// after the last one that simulation cannot refute are skipped: they would all fail, and
/// earlier ones still run because they change the solver state that later answers depend on.
fn node_resub<S: SatSolver>(
    ntk: &Network,
    window: &Window,
    params: &MfsParams,
    screen: &mut RemovalScreen,
    new_solver: &impl Fn() -> S,
) -> Option<Edit> {
    let node = window.pivot;
    let (critical, mut removable): (Vec<usize>, Vec<usize>) =
        (0..ntk.fanin_count(node)).partition(|&f| {
            let fanin = ntk.fanins(node)[f];
            ntk.is_node(fanin) && ntk.fanout_count(fanin) == 1
        });
    if params.area_only {
        removable.clear();
    }
    if !removable.is_empty() {
        let care = screen.simulate(ntk, window);
        let last = removable.iter().rposition(|&f| {
            let mut others = ntk.fanins(node).to_vec();
            others.remove(f);
            !care.refutes(&others)
        });
        removable.truncate(last.map_or(0, |last| last + 1));
    }
    if critical.is_empty() && removable.is_empty() {
        return None;
    }
    let mut solver = WindowSolver::new(ntk, window, new_solver(), params.conflict_limit)?;
    let mut solve = |fanins: Vec<usize>, remove_only: bool| {
        fanins
            .into_iter()
            .find_map(|f| resub_solve(ntk, window, &mut solver, f, remove_only, params))
    };
    solve(critical, false).or_else(|| solve(removable, true))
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
                let div_lim = window.divs.len().min(48);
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
