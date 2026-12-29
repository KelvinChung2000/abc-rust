//! The resubstitution loop (ABC's `opt/sfm/sfmCore.c`).

use crate::opt::sfm::MfsParams;
use crate::opt::sfm::ntk::{Network, ObjId};
use crate::opt::sfm::screen::RemovalScreen;
use crate::opt::sfm::solve::{Interpolant, WindowSolver};
use crate::opt::sfm::window::{Window, WindowBuilder, WindowLimits};
use crate::sat::{SatSolver, SatVar};

/// Nodes with more fanins are not resubstituted (ABC's `SFM_SUPP_MAX`).
const SUPPORT_MAX: usize = 8;

/// Port of Sfm_NtkPerform (sfmCore.c). Returns how many nodes changed.
pub fn perform<S: SatSolver>(
    ntk: &mut Network,
    params: &MfsParams,
    new_solver: &mut impl FnMut() -> S,
) -> usize {
    let limits = WindowLimits {
        tfo_levels: params.tfo_levels,
        fanout_max: params.fanout_max,
        window_size_max: params.window_size_max,
        level_max: ntk.max_level() + params.growth_level as i32,
    };
    let mut builder = WindowBuilder::new(ntk.obj_count());
    let mut screen = RemovalScreen::new(ntk);
    let mut changed = 0;
    let mut tried = 0;
    for node in ntk.nodes() {
        if ntk.is_fixed(node) {
            continue;
        }
        if params
            .depth_max
            .is_some_and(|max| ntk.level(node) > max as i32)
        {
            continue;
        }
        if ntk.fanin_count(node) > SUPPORT_MAX {
            continue;
        }
        let mut rounds = 0;
        while node_resub(
            ntk,
            node,
            params,
            &limits,
            &mut builder,
            &mut screen,
            new_solver,
        ) {
            rounds += 1;
        }
        changed += usize::from(rounds > 0);
        tried += 1;
        if params.nodes_max.is_some_and(|max| tried >= max) {
            break;
        }
    }
    changed
}

/// Port of Sfm_NodeResub (sfmCore.c): tries the single-fanout node fanins with
/// resubstitution, then (unless `area_only`) the other fanins with removal only. Removals
/// after the last one that simulation cannot refute are skipped: they would all fail, and
/// earlier ones still run because they change the solver state that later answers depend on.
fn node_resub<S: SatSolver>(
    ntk: &mut Network,
    node: ObjId,
    params: &MfsParams,
    limits: &WindowLimits,
    builder: &mut WindowBuilder,
    screen: &mut RemovalScreen,
    new_solver: &mut impl FnMut() -> S,
) -> bool {
    // Without fanins nothing can be tried; ABC builds the window anyway, and for nodes
    // deleted earlier it reads their stale CNF out of bounds.
    if ntk.fanin_count(node) == 0 {
        return false;
    }
    let Some(window) = builder.create(ntk, node, limits) else {
        return false;
    };
    let (critical, mut removable): (Vec<usize>, Vec<usize>) =
        (0..ntk.fanin_count(node)).partition(|&f| {
            let fanin = ntk.fanins(node)[f];
            ntk.is_node(fanin) && ntk.fanout_count(fanin) == 1
        });
    if params.area_only {
        removable.clear();
    }
    if !removable.is_empty() {
        let care = screen.simulate(ntk, &window);
        let last = removable.iter().rposition(|&f| {
            let mut others = ntk.fanins(node).to_vec();
            others.remove(f);
            !care.refutes(&others)
        });
        removable.truncate(last.map_or(0, |last| last + 1));
    }
    if critical.is_empty() && removable.is_empty() {
        return false;
    }
    let Some(mut solver) = WindowSolver::new(ntk, &window, new_solver(), params.conflict_limit)
    else {
        return false;
    };
    critical
        .into_iter()
        .any(|f| resub_solve(ntk, &window, &mut solver, f, false, params))
        || removable
            .into_iter()
            .any(|f| resub_solve(ntk, &window, &mut solver, f, true, params))
}

/// Port of Sfm_NodeResubSolve (sfmCore.c): drops fanin `f` of the pivot, or replaces it
/// by the first divisor that separates every counterexample seen so far.
fn resub_solve<S: SatSolver>(
    ntk: &mut Network,
    window: &Window,
    solver: &mut WindowSolver<S>,
    f: usize,
    remove_only: bool,
    params: &MfsParams,
) -> bool {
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
        Interpolant::Undecided => return false,
        Interpolant::Feasible(truth) => (Vec::new(), truth),
        Interpolant::Infeasible => {
            if remove_only || params.rr_only || window.divs.is_empty() {
                return false;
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
                    Interpolant::Undecided => return false,
                    Interpolant::Feasible(truth) => break Some((vec![div], truth)),
                    Interpolant::Infeasible => {}
                }
                if solver.cex_count() == 64 {
                    return false;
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
                        Interpolant::Undecided => return false,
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
                match found {
                    Some(res) => res,
                    None => return false,
                }
            } else {
                return false;
            }
        }
    };
    if new_fanins.len() <= 1 {
        let fanins_before = ntk.fanin_count(node);
        ntk.update(node, f, new_fanins.first().copied(), &truth);
        assert!(
            ntk.fanin_count(node) <= fanins_before,
            "resubstitution cannot add fanins"
        );
    } else {
        ntk.update_multi(node, f, &new_fanins, &truth);
    }
    true
}
