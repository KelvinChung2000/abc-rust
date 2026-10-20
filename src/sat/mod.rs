//! SAT interface of the CNF-based passes (`&sweep`, `&dch`, `&mfs`) and its adapters.
//!
//! Passes are generic over [`SatSolver`] and never name a concrete solver.

use std::ops::Not;

mod batsat;

pub use self::batsat::BatSat;

#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct SatVar(u32);

impl SatVar {
    pub fn index(self) -> usize {
        self.0 as usize
    }

    pub fn from_index(index: usize) -> SatVar {
        SatVar(u32::try_from(index).expect("SAT var index exceeds u32"))
    }
}

/// `2 * var + negated`, the same encoding ABC's `toLitCond` uses.
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct SatLit(u32);

impl SatLit {
    pub fn new(var: SatVar, negated: bool) -> SatLit {
        SatLit(var.0 * 2 + u32::from(negated))
    }

    pub fn positive(var: SatVar) -> SatLit {
        SatLit::new(var, false)
    }

    pub fn var(self) -> SatVar {
        SatVar(self.0 >> 1)
    }

    pub fn is_negated(self) -> bool {
        self.0 & 1 == 1
    }
}

impl Not for SatLit {
    type Output = SatLit;

    fn not(self) -> SatLit {
        SatLit(self.0 ^ 1)
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum SatOutcome {
    Sat,
    Unsat,
    /// The conflict limit was reached. ABC's `l_Undef`.
    Undecided,
}

pub trait SatSolver {
    fn new_var(&mut self) -> SatVar;

    fn num_vars(&self) -> usize;

    /// Returns `false` when the clause makes the formula trivially unsatisfiable.
    fn add_clause(&mut self, lits: &[SatLit]) -> bool;

    /// Solves under `assumptions`, returning [`SatOutcome::Undecided`] once more than
    /// `conflict_limit` conflicts are spent in this call, as bsat's `sat_solver_solve`
    /// (`stats.conflicts > nConfLimit`). `None` means no limit.
    fn solve(&mut self, assumptions: &[SatLit], conflict_limit: Option<u64>) -> SatOutcome;

    /// Value of `var` in the model of the last solve.
    ///
    /// # Panics
    /// If the last solve did not return [`SatOutcome::Sat`] or the solver changed since.
    fn model_value(&self, var: SatVar) -> bool;

    /// After a solve that returned [`SatOutcome::Unsat`] under assumptions, the clause the
    /// formula implies over the negations of the responsible assumptions (ABC's
    /// `sat_solver_final`: each literal is `!a` for a failed assumption `a`).
    ///
    /// # Panics
    /// If the last solve did not return [`SatOutcome::Unsat`] or the solver changed since.
    fn final_conflict(&self) -> Vec<SatLit>;

    /// Unit propagation at decision level 0. Returns `false` when it reaches a conflict,
    /// so the formula is unsatisfiable (ABC's `sat_solver_simplify`).
    fn simplify(&mut self) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn vars(solver: &mut impl SatSolver, count: usize) -> Vec<SatVar> {
        (0..count).map(|_| solver.new_var()).collect()
    }

    /// Pigeonhole: `holes + 1` pigeons in `holes` holes, unsatisfiable only after search.
    fn add_pigeonhole(solver: &mut impl SatSolver, holes: usize) {
        let pigeons = holes + 1;
        let x = vars(solver, pigeons * holes);
        let at = |p: usize, h: usize| x[p * holes + h];
        for p in 0..pigeons {
            let clause: Vec<SatLit> = (0..holes).map(|h| SatLit::positive(at(p, h))).collect();
            assert!(solver.add_clause(&clause));
        }
        for h in 0..holes {
            for p in 0..pigeons {
                for q in p + 1..pigeons {
                    assert!(
                        solver.add_clause(&[
                            !SatLit::positive(at(p, h)),
                            !SatLit::positive(at(q, h))
                        ])
                    );
                }
            }
        }
    }

    #[rstest]
    #[case::batsat(BatSat::default())]
    fn adapter_semantics(#[case] mut solver: impl SatSolver) {
        assert_eq!(solver.num_vars(), 0);
        let v = vars(&mut solver, 3);
        assert_eq!(v.iter().map(|v| v.index()).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(solver.num_vars(), 3);
        let [a, b, c] = [v[0], v[1], v[2]].map(SatLit::positive);

        assert!(solver.add_clause(&[!a, !b]));
        assert_eq!(solver.solve(&[a, b, c], None), SatOutcome::Unsat);
        let mut conflict = solver.final_conflict();
        conflict.sort();
        assert_eq!(conflict, [!a, !b]);

        assert_eq!(solver.solve(&[a, !c], None), SatOutcome::Sat);
        assert!(solver.model_value(a.var()));
        assert!(!solver.model_value(b.var()));
        assert!(!solver.model_value(c.var()));

        assert!(solver.add_clause(&[a]));
        assert!(solver.simplify());
        let _ = solver.add_clause(&[b]);
        assert!(!solver.simplify());
    }

    #[rstest]
    #[case::batsat(BatSat::default())]
    fn conflict_limit_leaves_hard_query_undecided(#[case] mut solver: impl SatSolver) {
        add_pigeonhole(&mut solver, 7);
        assert_eq!(solver.solve(&[], Some(1)), SatOutcome::Undecided);
        assert_eq!(solver.solve(&[], None), SatOutcome::Unsat);
    }
}
