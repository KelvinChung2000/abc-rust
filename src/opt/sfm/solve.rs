//! Window SAT encoding and interpolation (ABC's `opt/sfm/sfmSat.c`).

use rustc_hash::FxHashMap;

use crate::opt::sfm::cnf::translate_cnf;
use crate::opt::sfm::ntk::{Network, ObjId};
use crate::opt::sfm::window::Window;
use crate::sat::{SatLit, SatOutcome, SatSolver, SatVar};
use crate::truth::{elementary, word_count};

/// Result of [`WindowSolver::interpolant`] (ABC encodes the first two as the sentinel words
/// `SFM_SAT_UNDEC` and `SFM_SAT_SAT`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Interpolant {
    /// The conflict limit was hit.
    Undecided,
    /// Some onset and offset minterms agree on every candidate fanin; a counterexample was
    /// recorded.
    Infeasible,
    /// The pivot is a function of the candidate fanins; truth table over them.
    Feasible(Vec<u64>),
}

/// The SAT instance of one window plus the counterexample signatures of its divisors.
pub struct WindowSolver<S> {
    solver: S,
    vars: FxHashMap<ObjId, SatVar>,
    pivot_var: SatVar,
    /// Position of each divisor in `window.divs`.
    div_index: FxHashMap<ObjId, usize>,
    /// SAT variables of `window.divs`, in order (ABC's `vDivVars`).
    div_vars: Vec<SatVar>,
    /// Bit `c` of entry `i` is set when divisor `i` differs between the onset and offset
    /// minterms of counterexample `c` (ABC's `vDivCexes`).
    div_cexes: Vec<u64>,
    cex_count: usize,
    conflict_limit: Option<u64>,
}

impl<S: SatSolver> WindowSolver<S> {
    /// Port of Sfm_NtkWindowToSolver (sfmSat.c). Returns `None` when the window CNF is
    /// unsatisfiable at level 0.
    pub fn new(
        ntk: &Network,
        window: &Window,
        mut solver: S,
        conflict_limit: Option<u64>,
    ) -> Option<WindowSolver<S>> {
        // ABC preallocates this many variables and leaves variable 0 unused.
        let reserved = 1 + window.order.len() + window.tfo.len() + window.roots.len() + 10;
        assert_eq!(solver.num_vars(), 0, "the window solver must start empty");
        for _ in 0..reserved {
            solver.new_var();
        }
        let mut next_var = 1;
        let mut fresh = || {
            let var = SatVar::from_index(next_var);
            next_var += 1;
            assert!(
                var.index() < reserved,
                "window used more SAT variables than reserved"
            );
            var
        };
        let mut vars: FxHashMap<ObjId, SatVar> = FxHashMap::default();
        for &obj in &window.order {
            let previous = vars.insert(obj, fresh());
            assert!(
                previous.is_none(),
                "{obj:?} appears twice in the window order"
            );
        }
        let var_of = |vars: &FxHashMap<ObjId, SatVar>, obj: ObjId| -> SatVar {
            *vars
                .get(&obj)
                .unwrap_or_else(|| panic!("{obj:?} has no SAT variable in this window"))
        };
        let div_vars: Vec<SatVar> = window.divs.iter().map(|&d| var_of(&vars, d)).collect();
        let add_node = |solver: &mut S,
                        vars: &FxHashMap<ObjId, SatVar>,
                        obj: ObjId,
                        pivot: Option<SatVar>|
         -> bool {
            let mut map: Vec<SatVar> = ntk.fanins(obj).iter().map(|&f| var_of(vars, f)).collect();
            map.push(var_of(vars, obj));
            translate_cnf(ntk.cnf(obj), &map, pivot)
                .iter()
                .all(|clause| solver.add_clause(clause))
        };
        for &obj in &window.order {
            if ntk.is_pi(obj) {
                continue;
            }
            if !add_node(&mut solver, &vars, obj, None) {
                return None;
            }
        }
        let pivot_var = var_of(&vars, window.pivot);
        if !window.tfo.is_empty() {
            assert!(!window.roots.is_empty(), "a window with a TFO has roots");
            assert!(
                window.tfo[0] != window.pivot,
                "the pivot is not part of its TFO"
            );
            let root_vars: Vec<SatVar> = window.roots.iter().map(|&r| var_of(&vars, r)).collect();
            for &obj in &window.tfo {
                vars.insert(obj, fresh());
            }
            for &obj in &window.tfo {
                assert!(ntk.is_node(obj), "TFO object {obj:?} must be a node");
                if !add_node(&mut solver, &vars, obj, Some(pivot_var)) {
                    return None;
                }
            }
            let mut miter = Vec::with_capacity(window.roots.len());
            for (&root, &old) in window.roots.iter().zip(&root_vars) {
                let out = fresh();
                add_xor(&mut solver, old, var_of(&vars, root), out);
                miter.push(SatLit::positive(out));
            }
            if !solver.add_clause(&miter) {
                return None;
            }
        }
        if !solver.simplify() {
            return None;
        }
        Some(WindowSolver {
            solver,
            vars,
            pivot_var,
            div_index: window
                .divs
                .iter()
                .enumerate()
                .map(|(i, &d)| (d, i))
                .collect(),
            div_cexes: vec![0; div_vars.len()],
            div_vars,
            cex_count: 0,
            conflict_limit,
        })
    }

    /// SAT variable of a window object.
    pub fn var(&self, obj: ObjId) -> SatVar {
        *self
            .vars
            .get(&obj)
            .unwrap_or_else(|| panic!("{obj:?} has no SAT variable in this window"))
    }

    /// Clears the counterexamples before a new fanin is tried (the start of
    /// Sfm_NodeResubSolve).
    pub fn reset_cexes(&mut self) {
        self.cex_count = 0;
        self.div_cexes.fill(0);
    }

    pub fn cex_count(&self) -> usize {
        self.cex_count
    }

    /// Whether no further counterexample fits.
    pub fn is_full(&self) -> bool {
        self.cex_count == 64
    }

    pub fn div_cexes(&self) -> &[u64] {
        &self.div_cexes
    }

    /// Whether one of `divisors` differs between the two minterms of every counterexample.
    pub fn cexes_are_separated_by(&self, divisors: &[ObjId]) -> bool {
        let all = u64::MAX
            .checked_shr(64 - self.cex_count as u32)
            .unwrap_or(0);
        let seen = divisors
            .iter()
            .fold(0, |seen, d| seen | self.div_cexes[self.div_index[d]]);
        seen == all
    }

    /// Port of Sfm_ComputeInterpolant (sfmSat.c): enumerates onset cubes of the pivot over
    /// `candidates` until the onset is covered or an onset and an offset minterm agree.
    pub fn interpolant(&mut self, candidates: &[SatVar]) -> Interpolant {
        assert!(
            candidates.len() <= super::SFM_FANIN_MAX,
            "too many interpolant variables"
        );
        let n_words = word_count(candidates.len());
        let gate_index = self.solver.num_vars();
        let gate = self.solver.new_var();
        assert_eq!(
            gate.index(),
            gate_index,
            "SAT variables are numbered densely"
        );
        let onset = [SatLit::positive(self.pivot_var), SatLit::positive(gate)];
        let mut truth = vec![0u64; n_words];
        let values = loop {
            match self.solver.solve(&onset, self.conflict_limit) {
                SatOutcome::Undecided => return Interpolant::Undecided,
                SatOutcome::Unsat => return Interpolant::Feasible(truth),
                SatOutcome::Sat => {}
            }
            let values: Vec<bool> = self
                .div_vars
                .iter()
                .map(|&v| self.solver.model_value(v))
                .collect();
            let mut offset = Vec::with_capacity(candidates.len() + 1);
            offset.push(!onset[0]);
            offset.extend(
                candidates
                    .iter()
                    .map(|&v| SatLit::new(v, !self.solver.model_value(v))),
            );
            match self.solver.solve(&offset, self.conflict_limit) {
                SatOutcome::Undecided => return Interpolant::Undecided,
                SatOutcome::Sat => break values,
                SatOutcome::Unsat => {}
            }
            let mut cube = vec![u64::MAX; n_words];
            let mut block = vec![!onset[1]];
            for lit in self.solver.final_conflict() {
                if lit == onset[0] {
                    continue;
                }
                block.push(lit);
                let index = candidates
                    .iter()
                    .position(|&v| v == lit.var())
                    .unwrap_or_else(|| panic!("final conflict literal {lit:?} is not a candidate"));
                let elem = elementary(index, n_words);
                // A positive conflict literal blocks the candidate's 0 value.
                let negate = !lit.is_negated();
                for (c, e) in cube.iter_mut().zip(&elem) {
                    *c &= if negate { !e } else { *e };
                }
            }
            for (t, c) in truth.iter_mut().zip(&cube) {
                *t |= c;
            }
            let ok = self.solver.add_clause(&block);
            assert!(
                ok,
                "blocking an onset cube cannot make the window unsatisfiable"
            );
        };
        for (i, &var) in self.div_vars.iter().enumerate() {
            if values[i] != self.solver.model_value(var) {
                let bit = 1u64 << self.cex_count;
                assert!(self.div_cexes[i] & bit == 0, "counterexample bit set twice");
                self.div_cexes[i] ^= bit;
            }
        }
        self.cex_count += 1;
        Interpolant::Infeasible
    }
}

/// Port of sat_solver_add_xor (satSolver.h) with `fCompl = 0`: `a = b ^ c`.
fn add_xor<S: SatSolver>(solver: &mut S, a: SatVar, b: SatVar, c: SatVar) {
    let lit = SatLit::new;
    for clause in [
        [lit(a, true), lit(b, true), lit(c, true)],
        [lit(a, true), lit(b, false), lit(c, false)],
        [lit(a, false), lit(b, true), lit(c, false)],
        [lit(a, false), lit(b, false), lit(c, true)],
    ] {
        let ok = solver.add_clause(&clause);
        assert!(ok, "XOR clauses over a fresh variable cannot conflict");
    }
}
