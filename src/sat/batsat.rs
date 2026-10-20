//! [`SatSolver`] on batsat, a pure-Rust port of MiniSat 2.2.

use ::batsat::{Callbacks, ClauseKind, Lit, Solver, SolverInterface, SolverOpts, Var, lbool};

use super::{SatLit, SatOutcome, SatSolver, SatVar};

/// Per-call conflict budget. batsat keeps its own budget private, so conflicts are counted
/// through the learnt clause of each non-root conflict, and `stop` is polled where bsat checks
/// `nConfLimit`: before a decision and after each restart.
#[derive(Default)]
struct ConflictBudget {
    limit: Option<u64>,
    conflicts: u64,
}

impl Callbacks for ConflictBudget {
    fn on_start(&mut self) {
        self.conflicts = 0;
    }

    fn on_new_clause(&mut self, _clause: &[Lit], kind: ClauseKind) {
        if kind == ClauseKind::Learnt {
            self.conflicts += 1;
        }
    }

    fn stop(&self) -> bool {
        self.limit.is_some_and(|limit| self.conflicts > limit)
    }
}

pub struct BatSat {
    solver: Solver<ConflictBudget>,
    clause: Vec<Lit>,
    last: Option<SatOutcome>,
    final_conflict: Vec<SatLit>,
}

impl Default for BatSat {
    fn default() -> Self {
        BatSat {
            solver: Solver::new(SolverOpts::default(), ConflictBudget::default()),
            clause: Vec::new(),
            last: None,
            final_conflict: Vec::new(),
        }
    }
}

fn batsat_var(var: SatVar) -> Var {
    Var::unsafe_from_idx(u32::try_from(var.index()).expect("SAT var fits u32"))
}

fn to_batsat(lit: SatLit) -> Lit {
    // batsat's `sign` is true for the positive literal.
    Lit::new(batsat_var(lit.var()), !lit.is_negated())
}

fn from_batsat(lit: Lit) -> SatLit {
    SatLit::new(SatVar::from_index(lit.var().idx() as usize), !lit.sign())
}

impl SatSolver for BatSat {
    fn new_var(&mut self) -> SatVar {
        self.last = None;
        SatVar::from_index(self.solver.new_var_default().idx() as usize)
    }

    fn num_vars(&self) -> usize {
        self.solver.num_vars() as usize
    }

    fn add_clause(&mut self, lits: &[SatLit]) -> bool {
        self.last = None;
        self.clause.clear();
        self.clause.extend(lits.iter().map(|&lit| to_batsat(lit)));
        self.solver.add_clause_reuse(&mut self.clause)
    }

    fn solve(&mut self, assumptions: &[SatLit], conflict_limit: Option<u64>) -> SatOutcome {
        self.solver.cb_mut().limit = conflict_limit;
        let lits: Vec<Lit> = assumptions.iter().map(|&lit| to_batsat(lit)).collect();
        let result = self.solver.solve_limited(&lits);
        let outcome = if result == lbool::TRUE {
            SatOutcome::Sat
        } else if result == lbool::FALSE {
            SatOutcome::Unsat
        } else {
            SatOutcome::Undecided
        };
        self.final_conflict.clear();
        if outcome == SatOutcome::Unsat {
            self.final_conflict
                .extend(self.solver.unsat_core().iter().map(|&lit| from_batsat(lit)));
        }
        self.last = Some(outcome);
        outcome
    }

    fn model_value(&self, var: SatVar) -> bool {
        assert_eq!(
            self.last,
            Some(SatOutcome::Sat),
            "model read without a satisfiable last solve"
        );
        let value = self.solver.value_var(batsat_var(var));
        assert!(value != lbool::UNDEF, "{var:?} has no model value");
        value == lbool::TRUE
    }

    fn final_conflict(&self) -> Vec<SatLit> {
        assert_eq!(
            self.last,
            Some(SatOutcome::Unsat),
            "final conflict read without an unsatisfiable last solve"
        );
        self.final_conflict.clone()
    }

    fn simplify(&mut self) -> bool {
        self.last = None;
        SolverInterface::simplify(&mut self.solver)
    }
}
