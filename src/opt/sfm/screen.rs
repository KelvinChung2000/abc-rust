//! Finds the nodes that resubstitution cannot change, mostly without SAT.

use crate::opt::sfm::MfsParams;
use crate::opt::sfm::ntk::{Network, ObjId};
use crate::opt::sfm::resub::{PAIR_DIVISORS, is_critical};
use crate::opt::sfm::sim::{Patterns, WindowPatterns};
use crate::opt::sfm::solve::{Interpolant, WindowSolver};
use crate::opt::sfm::window::Window;
use crate::sat::{SatSolver, SatVar};

/// Asks whether some resubstitution of the pivot exists. The solver, built by the first query
/// that needs it, sees only what neither the patterns nor its own counterexamples refute.
pub struct Screen<'a, S, F> {
    ntk: &'a Network,
    window: &'a Window,
    params: &'a MfsParams,
    new_solver: &'a F,
    patterns: WindowPatterns<'a>,
    solver: Option<WindowSolver<S>>,
}

impl<'a, S: SatSolver, F: Fn() -> S> Screen<'a, S, F> {
    pub fn new(
        ntk: &'a Network,
        window: &'a Window,
        params: &'a MfsParams,
        patterns: &'a Patterns,
        new_solver: &'a F,
    ) -> Self {
        Screen {
            ntk,
            window,
            params,
            new_solver,
            patterns: WindowPatterns::new(ntk, patterns, window),
            solver: None,
        }
    }

    /// `false` proves that Sfm_NodeResub finds no edit.
    pub fn may_change(&mut self) -> bool {
        (0..self.ntk.fanin_count(self.window.pivot)).any(|f| self.may_drop(f))
    }

    fn may_drop(&mut self, f: usize) -> bool {
        let (ntk, window, params) = (self.ntk, self.window, self.params);
        let node = window.pivot;
        let mut kept = ntk.fanins(node).to_vec();
        let removed = kept.remove(f);
        let critical = is_critical(ntk, removed);
        if !critical && params.area_only {
            return false;
        }
        if let Some(solver) = &mut self.solver {
            solver.reset_cexes();
        }
        if !self.patterns.refute(&kept) && self.may_suffice(&kept, &[]) {
            return true;
        }
        if !critical || params.rr_only {
            return false;
        }
        let mut single: Vec<[ObjId; 1]> = window.divs.iter().map(|&div| [div]).collect();
        if self.may_help(&kept, &mut single) {
            return true;
        }
        if params
            .max_lut_size
            .is_none_or(|max| ntk.fanin_count(node) >= max)
        {
            return false;
        }
        let near: Vec<ObjId> = (window.divs.iter().take(PAIR_DIVISORS).copied())
            .filter(|div| !ntk.fanins(node).contains(div))
            .collect();
        let mut pairs: Vec<[ObjId; 2]> = (near.iter().enumerate())
            .flat_map(|(i, &a)| near[i + 1..].iter().map(move |&b| [a, b]))
            .collect();
        self.may_help(&kept, &mut pairs)
    }

    /// Whether the pivot may be a function of `kept` and one of `sets`.
    fn may_help<const N: usize>(&mut self, kept: &[ObjId], sets: &mut Vec<[ObjId; N]>) -> bool {
        self.patterns.retain_allowed(kept, sets);
        sets.iter().any(|set| {
            let refuted = |s: &WindowSolver<S>| !s.cexes_are_separated_by(set);
            !self.solver.as_ref().is_some_and(refuted) && self.may_suffice(kept, set)
        })
    }

    /// Whether the pivot is a function of `kept` and `new`, or the solver cannot tell.
    fn may_suffice(&mut self, kept: &[ObjId], new: &[ObjId]) -> bool {
        if self.solver.is_none() {
            let limit = self.params.conflict_limit;
            self.solver = WindowSolver::new(self.ntk, self.window, (self.new_solver)(), limit);
        }
        let Some(solver) = &mut self.solver else {
            return true;
        };
        if solver.is_full() {
            return true;
        }
        let candidates: Vec<SatVar> = kept.iter().chain(new).map(|&k| solver.var(k)).collect();
        solver.interpolant(&candidates) != Interpolant::Infeasible
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::opt::sfm::ntk::random_network;
    use crate::opt::sfm::window::{WindowBuilder, WindowLimits};
    use crate::sat::BatSat;

    #[rstest]
    fn refutes_exactly_the_removals_sat_finds_infeasible(#[values(0, 1, 2, 3, 4, 5)] seed: u32) {
        let ntk = random_network(seed);
        let limits = WindowLimits {
            tfo_levels: 5,
            fanout_max: 30,
            window_size_max: None,
            level_max: ntk.max_level(),
        };
        let params = MfsParams::default();
        let mut builder = WindowBuilder::new(ntk.obj_count());
        let patterns = Patterns::new(&ntk);
        let mut verdicts = [0; 2];
        for node in ntk.nodes() {
            let window = builder.create(&ntk, node, &limits).expect("no size limit");
            let mut screen = Screen::new(&ntk, &window, &params, &patterns, &BatSat::default);
            for f in 0..ntk.fanin_count(node) {
                let mut others = ntk.fanins(node).to_vec();
                others.remove(f);
                let refuted = screen.patterns.refute(&others);
                let infeasible = WindowSolver::new(&ntk, &window, BatSat::default(), None)
                    .is_some_and(|mut solver| {
                        let candidates: Vec<_> = others.iter().map(|&o| solver.var(o)).collect();
                        solver.interpolant(&candidates) == Interpolant::Infeasible
                    });
                assert_eq!(refuted, infeasible, "fanin {f} of {node:?}");
                verdicts[usize::from(refuted)] += 1;
            }
        }
        assert!(verdicts.iter().all(|&n| n > 0), "{verdicts:?}");
    }
}
