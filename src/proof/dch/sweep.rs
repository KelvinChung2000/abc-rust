//! SAT sweeping of the candidate classes into proved representatives (dchSweep.c).

use crate::aig::random::Random;
use crate::aig::{Aig, Lit, Node, Var};
use crate::sat::SatSolver;

use super::DchParams;
use super::classes::CandidateClasses;
use super::phased_strash::PhasedStrash;
use super::sat::{Equivalence, SatSession};
use super::traverse::TravIds;

/// State of one sweep (`Dch_Man_t` minus statistics), consumed by [`Sweeper::run`].
pub(crate) struct Sweeper<'a, S, F> {
    pub(super) aig: &'a Aig,
    pub(super) phases: &'a [bool],
    /// AND fanouts of every var (`Aig_ManFanoutStart`); CO fanouts never matter here.
    pub(super) fanouts: Vec<Vec<Var>>,
    pub(super) simulate_tfo: bool,
    pub(super) classes: CandidateClasses,
    /// AIG of proved-distinct nodes (`pAigFraig`).
    pub(super) fraig: PhasedStrash,
    /// Fraig literal of each var (`pData`); `None` once a check on the var timed out.
    pub(super) fraig_of: Vec<Option<Lit>>,
    /// Representative at the time of proof (`pReprsProved`).
    pub(super) proved: Vec<Option<Var>>,
    pub(super) sat: SatSession<S, F>,
    /// Counter-example values (`fMarkB`).
    pub(super) cex: Vec<bool>,
    pub(super) trav: TravIds,
    /// Classes already collected for resimulation (`fMarkA`).
    pub(super) class_marked: Vec<bool>,
    pub(super) random: Random,
}

impl<'a, S: SatSolver, F: FnMut() -> S> Sweeper<'a, S, F> {
    /// Port of Dch_ManCreate (dchMan.c).
    pub fn new(
        aig: &'a Aig,
        phases: &'a [bool],
        classes: CandidateClasses,
        random: Random,
        params: &DchParams,
        new_solver: F,
    ) -> Self {
        let num_vars = aig.num_vars();
        let mut fanouts: Vec<Vec<Var>> = vec![Vec::new(); num_vars];
        for var in aig.and_vars() {
            let Node::And { fanin0, fanin1 } = aig.node(var) else {
                unreachable!("and_vars yields ANDs")
            };
            fanouts[fanin0.var().index()].push(var);
            fanouts[fanin1.var().index()].push(var);
        }
        Sweeper {
            aig,
            phases,
            fanouts,
            simulate_tfo: params.simulate_tfo,
            classes,
            fraig: PhasedStrash::new(),
            fraig_of: vec![None; num_vars],
            proved: vec![None; num_vars],
            sat: SatSession::new(params, new_solver),
            cex: vec![false; num_vars],
            trav: TravIds::new(num_vars),
            class_marked: vec![false; num_vars],
            random,
        }
    }

    fn fraig_lit(&self, lit: Lit) -> Option<Lit> {
        self.fraig_of[lit.var().index()].map(
            |base| {
                if lit.is_complemented() { !base } else { base }
            },
        )
    }

    /// Port of Dch_ManSweep (dchSweep.c). Returns the proved representative of every var.
    pub fn run(mut self) -> Vec<Option<Var>> {
        self.fraig_of[Var::CONST.index()] = Some(Lit::FALSE);
        for &ci in self.aig.cis() {
            self.fraig_of[ci.index()] = Some(self.fraig.add_ci());
        }
        for var in self.aig.and_vars() {
            let Node::And { fanin0, fanin1 } = self.aig.node(var) else {
                unreachable!("and_vars yields ANDs")
            };
            let (Some(a), Some(b)) = (self.fraig_lit(fanin0), self.fraig_lit(fanin1)) else {
                continue;
            };
            let lit = self.fraig.and(a, b);
            self.fraig_of[var.index()] = Some(lit);
            self.sweep_node(var);
        }
        self.proved
    }

    /// Port of Dch_ManSweepNode (dchSweep.c).
    fn sweep_node(&mut self, var: Var) {
        let Some(repr) = self.classes.repr(var) else {
            return;
        };
        let Some(obj_fraig) = self.fraig_of[var.index()] else {
            return;
        };
        let Some(repr_fraig) = self.fraig_of[repr.index()] else {
            return;
        };
        if obj_fraig.var() == repr_fraig.var() {
            self.proved[var.index()] = Some(repr);
            return;
        }
        assert_ne!(
            obj_fraig.var(),
            Var::CONST,
            "{var:?} became constant in the fraig but its candidate is {repr:?}"
        );
        match self
            .sat
            .nodes_are_equiv(&self.fraig, repr_fraig.var(), obj_fraig.var())
        {
            Equivalence::Undecided => self.fraig_of[var.index()] = None,
            Equivalence::Proved => {
                let complement = self.phases[var.index()] ^ self.phases[repr.index()];
                self.fraig_of[var.index()] =
                    Some(if complement { !repr_fraig } else { repr_fraig });
                self.proved[var.index()] = Some(repr);
            }
            Equivalence::Disproved => {
                if self.simulate_tfo {
                    self.resimulate_cex(var, repr);
                } else {
                    self.resimulate_cex_class(var, repr);
                }
                assert_ne!(
                    self.classes.repr(var),
                    Some(repr),
                    "counter-example did not separate {var:?} from {repr:?}"
                );
            }
        }
    }
}
