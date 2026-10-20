//! The resubstitution loop (ABC's `opt/sfm/sfmCore.c`).

use crate::opt::sfm::MfsParams;
use crate::opt::sfm::ntk::{Network, ObjId};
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
        while node_resub(ntk, node, params, &limits, &mut builder, new_solver) {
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
/// resubstitution, then (unless `area_only`) the other fanins with removal only.
fn node_resub<S: SatSolver>(
    ntk: &mut Network,
    node: ObjId,
    params: &MfsParams,
    limits: &WindowLimits,
    builder: &mut WindowBuilder,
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
    let Some(mut solver) = WindowSolver::new(ntk, &window, new_solver(), params.conflict_limit)
    else {
        return false;
    };
    let critical = |ntk: &Network, fanin: ObjId| ntk.is_node(fanin) && ntk.fanout_count(fanin) == 1;
    for f in 0..ntk.fanin_count(node) {
        if critical(ntk, ntk.fanins(node)[f])
            && resub_solve(ntk, &window, &mut solver, f, false, params)
        {
            return true;
        }
    }
    if !params.area_only {
        for f in 0..ntk.fanin_count(node) {
            if !critical(ntk, ntk.fanins(node)[f])
                && resub_solve(ntk, &window, &mut solver, f, true, params)
            {
                return true;
            }
        }
    }
    false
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
    let (new_fanin, truth) = match solver.interpolant(&candidates) {
        Interpolant::Undecided => return false,
        Interpolant::Feasible(truth) => (None, truth),
        Interpolant::Infeasible => {
            if remove_only || params.rr_only || window.divs.is_empty() {
                return false;
            }
            loop {
                let mask = u64::MAX >> (64 - solver.cex_count());
                let Some(index) = solver
                    .div_cexes()
                    .iter()
                    .zip(&window.divs)
                    .position(|(&sign, &div)| sign == mask && Some(div) != skip)
                else {
                    return false;
                };
                let div = window.divs[index];
                candidates.push(solver.var(div));
                match solver.interpolant(&candidates) {
                    Interpolant::Undecided => return false,
                    Interpolant::Feasible(truth) => break (Some(div), truth),
                    Interpolant::Infeasible => {}
                }
                if solver.cex_count() == 64 {
                    return false;
                }
                candidates.pop();
            }
        }
    };
    let fanins_before = ntk.fanin_count(node);
    ntk.update(node, f, new_fanin, &truth);
    assert!(
        ntk.fanin_count(node) <= fanins_before,
        "resubstitution cannot add fanins"
    );
    true
}
