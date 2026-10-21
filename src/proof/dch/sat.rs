//! Recyclable SAT solver and the equivalence check of two fraig nodes (dchMan.c, dchSat.c).

use crate::aig::Var;
use crate::sat::{SatLit, SatOutcome, SatSolver};

use super::DchParams;
use super::cnf::{self, SatVarMap, sat_lit};
use super::phased_strash::PhasedStrash;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Equivalence {
    Proved,
    Disproved,
    /// The conflict limit was hit (ABC's `-1`).
    Undecided,
}

/// Solver owned by the sweep, recreated from the factory when it grows too large.
pub(crate) struct SatSession<S, F> {
    new_solver: F,
    solver: Option<S>,
    map: SatVarMap,
    calls_since_recycle: usize,
    conflict_limit: Option<u64>,
    sat_var_max: Option<usize>,
    calls_per_recycle: usize,
}

impl<S: SatSolver, F: FnMut() -> S> SatSession<S, F> {
    pub fn new(params: &DchParams, new_solver: F) -> Self {
        SatSession {
            new_solver,
            solver: None,
            map: SatVarMap::default(),
            calls_since_recycle: 0,
            conflict_limit: params.conflict_limit,
            sat_var_max: params.sat_var_max,
            calls_per_recycle: params.calls_per_recycle,
        }
    }

    /// Port of Dch_ManSatSolverRecycle (dchMan.c).
    fn recycle(&mut self) {
        self.map.clear();
        let mut solver = (self.new_solver)();
        assert_eq!(
            solver.num_vars(),
            0,
            "solver factory returned a non-empty solver"
        );
        // ABC leaves SAT var 0 unused and gives var 1 to the constant; keeping the same numbering
        // makes `num_vars` equal ABC's `nSatVars`.
        solver.new_var();
        let constant = solver.new_var();
        // The constant has value 0 and phase 0 here (value 1, phase 1 in ABC): its flipped var is 0.
        assert!(solver.add_clause(&[SatLit::new(constant, true)]));
        self.map.set(Var::CONST, constant);
        self.calls_since_recycle = 0;
        self.solver = Some(solver);
    }

    fn solve(&mut self, assumptions: [SatLit; 2]) -> SatOutcome {
        let solver = self.solver.as_mut().expect("solver exists after recycling");
        let outcome = solver.solve(&assumptions, self.conflict_limit);
        if outcome == SatOutcome::Unsat {
            assert!(
                solver.add_clause(&[!assumptions[0], !assumptions[1]]),
                "learned equivalence clause made the formula unsatisfiable"
            );
        }
        outcome
    }

    /// Port of Dch_NodesAreEquiv (dchSat.c). `old` is the representative's fraig var.
    pub fn nodes_are_equiv(&mut self, fraig: &PhasedStrash, old: Var, new: Var) -> Equivalence {
        assert_ne!(old, new, "equivalence check of a node with itself");
        self.calls_since_recycle += 1;
        let needs_recycle = match &self.solver {
            None => true,
            Some(solver) => {
                self.sat_var_max.is_some_and(|max| solver.num_vars() > max)
                    && self.calls_since_recycle > self.calls_per_recycle
            }
        };
        if needs_recycle {
            self.recycle();
        }
        let solver = self.solver.as_mut().expect("solver exists after recycling");
        cnf::add_node_to_solver(solver, fraig, &mut self.map, old);
        cnf::add_node_to_solver(solver, fraig, &mut self.map, new);
        let (phase_old, phase_new) = (fraig.phase(old), fraig.phase(new));
        let lit = |map: &SatVarMap, var: Var, negated: bool| sat_lit(fraig, map, var, negated);
        // ABC solves "old = 1, new differs" and then "old = 0, new differs". With ABC's constant
        // (true) as `old` only the first query runs and the second is skipped; our constant is
        // false, so the same single SAT call is our second query.
        if old != Var::CONST {
            let assumptions = [
                lit(&self.map, old, false),
                lit(&self.map, new, phase_old == phase_new),
            ];
            match self.solve(assumptions) {
                SatOutcome::Unsat => {}
                SatOutcome::Sat => return Equivalence::Disproved,
                SatOutcome::Undecided => return Equivalence::Undecided,
            }
        }
        let assumptions = [
            lit(&self.map, old, true),
            lit(&self.map, new, phase_old ^ phase_new),
        ];
        match self.solve(assumptions) {
            SatOutcome::Unsat => Equivalence::Proved,
            SatOutcome::Sat => Equivalence::Disproved,
            SatOutcome::Undecided => Equivalence::Undecided,
        }
    }

    /// `sat_solver_var_value` of a fraig var's SAT var in the last model; vars without a SAT
    /// var read as 0.
    pub fn model_value(&self, var: Var) -> bool {
        let solver = self
            .solver
            .as_ref()
            .expect("model read before any SAT call");
        self.map
            .get(var)
            .is_some_and(|sat_var| solver.model_value(sat_var))
    }
}
