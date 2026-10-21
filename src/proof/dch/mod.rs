//! Structural choices by SAT sweeping (`&dch`, ABC `src/proof/dch`) and the equivalence
//! computation it shares with `&sweep`.
//!
//! The snapshots and their miter are built by the `opt/dar` port (Dar_NewChoiceSynthesis and
//! Gia_ManChoiceMiter); [`compute_choices`] starts from that miter.

mod choice;
mod choice_aig;
mod classes;
mod cnf;
mod sat;
mod sim;
mod sim_sat;
mod strash;
mod sweep;
mod total;
mod traverse;

use std::num::NonZeroUsize;

use thiserror::Error;

use crate::aig::choice::{ChoiceAig, ChoiceError};
use crate::aig::random::Random;
use crate::aig::{Aig, Lit, Node, Var};
use crate::sat::SatSolver;

/// Dch_Pars_t (dch.h) fields that reach the equivalence and choice computation. `Default` is
/// Dch_ManSetDefaultParams (dchCore.c); `&sweep` uses it with its `-W -C -S -t` overrides.
///
/// Fixed in ABC and not represented: `fPolarFlip = 1` (SAT literals are always phase-flipped).
/// `fLightSynth` (`-f`) and `fPower` belong to the snapshot synthesis in `opt/dar`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DchParams {
    /// Simulation words per node (`nWords`, `-W`).
    pub sim_words: NonZeroUsize,
    /// Conflicts per SAT call (`nBTLimit`, `-C`); `None` is ABC's `-C 0`, no limit.
    pub conflict_limit: Option<u64>,
    /// SAT vars above which the solver is recycled (`nSatVarMax`, `-S`); `None` is ABC's
    /// `-S 0`, never recycle.
    pub sat_var_max: Option<usize>,
    /// SAT calls after a recycle before the next one may happen (`nCallsRecycle`).
    pub calls_per_recycle: usize,
    /// Refine every class in the TFO of a counter-example rather than the failing class only
    /// (`fSimulateTfo`, toggled by `-t`).
    pub simulate_tfo: bool,
    /// Drop choices whose structural support differs from the representative's
    /// (`fSkipRedSupp`, `-r`).
    pub skip_redundant_support: bool,
}

impl Default for DchParams {
    fn default() -> Self {
        DchParams {
            sim_words: NonZeroUsize::new(8).expect("8 is non-zero"),
            conflict_limit: Some(1000),
            sat_var_max: Some(5000),
            calls_per_recycle: 100,
            simulate_tfo: true,
            skip_redundant_support: false,
        }
    }
}

impl DchParams {
    /// The parameters of `&dch -f -r` as issued by Yosys `abc9` (`-f` only affects `opt/dar`).
    pub fn abc9_dch() -> Self {
        DchParams {
            skip_redundant_support: true,
            ..DchParams::default()
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DchError {
    #[error("miter has {outputs} outputs, not a multiple of {snapshots} snapshots")]
    MiterOutputs { outputs: usize, snapshots: usize },
    #[error("AND {var:?} has a constant fanin; dch needs a constant-propagated AIG")]
    ConstantFanin { var: Var },
    #[error("AND {var:?} has both fanins on one var; dch needs a structurally reduced AIG")]
    RepeatedFaninVar { var: Var },
    /// Gia_ManTestChoices failed. ABC then keeps the input AIG when there is no timing manager
    /// and keeps the choices when there is one; the session rejects both.
    #[error("choice member {member:?} has {fanouts} fanouts")]
    ChoiceMemberHasFanout { member: Var, fanouts: u32 },
    /// The choices violate a [`ChoiceAig`] invariant other than member fanout.
    #[error(transparent)]
    Choices(#[from] ChoiceError),
}

/// Proved equivalences of an AIG (`pReprs` after Dch_ComputeEquivalences), indexed by var.
///
/// `lit(v) == Some(r)` means `v` is functionally equal to the literal `r`, with
/// `r.var() < v`; `r` is `Lit::FALSE` or `Lit::TRUE` for a constant node. Only ANDs have
/// representatives and the relation is one level deep in the common case (a representative is
/// a class head when proved). ABC stores a bare representative pointer and recovers the
/// complement from the phases as `phase(v) ^ phase(r)`; here it is folded into the literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Representatives {
    reprs: Vec<Option<Lit>>,
}

impl Representatives {
    pub fn lit(&self, var: Var) -> Option<Lit> {
        self.reprs[var.index()]
    }

    /// Representative var only, as ABC's `Gia_ObjRepr` after Gia_ManReprFromAigRepr
    /// (`Var::CONST` for constants).
    pub fn var(&self, var: Var) -> Option<Var> {
        self.lit(var).map(Lit::var)
    }

    /// Port of Gia_ObjReprSelf (gia.h).
    pub fn var_or_self(&self, var: Var) -> Var {
        self.var(var).unwrap_or(var)
    }

    /// Some var has a representative (the scan at the top of Gia_ManEquivReduce).
    pub fn has_any(&self) -> bool {
        self.reprs.iter().any(Option::is_some)
    }

    pub fn len(&self) -> usize {
        self.reprs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.reprs.is_empty()
    }

    pub fn as_slice(&self) -> &[Option<Lit>] {
        &self.reprs
    }
}

fn check_reduced(aig: &Aig) -> Result<(), DchError> {
    for var in aig.and_vars() {
        let Node::And { fanin0, fanin1 } = aig.node(var) else {
            unreachable!("and_vars yields ANDs")
        };
        if fanin0.var() == Var::CONST || fanin1.var() == Var::CONST {
            return Err(DchError::ConstantFanin { var });
        }
        if fanin0.var() == fanin1.var() {
            return Err(DchError::RepeatedFaninVar { var });
        }
    }
    Ok(())
}

/// Port of Dch_ComputeEquivalences (dchCore.c).
///
/// Var order is ABC's object order: `&sweep` passes the GIA whose ids Gia_ManToAigSimple
/// keeps. With `simulate_tfo` off the constant-candidate window also counts ABC's CO ids;
/// see `Sweeper::resimulate_cex_class`.
pub fn compute_equivalences<S: SatSolver>(
    aig: &Aig,
    params: &DchParams,
    new_solver: impl FnMut() -> S,
) -> Result<Representatives, DchError> {
    check_reduced(aig)?;
    let phases = aig.phases();
    let mut random = Random::reset();
    let classes = sim::create_candidate_classes(aig, &phases, params.sim_words.get(), &mut random);
    let proved = sweep::Sweeper::new(aig, &phases, classes, random, params, new_solver).run();
    let reprs = proved
        .iter()
        .enumerate()
        .map(|(index, repr)| repr.map(|repr| Lit::new(repr, phases[index] ^ phases[repr.index()])))
        .collect();
    Ok(Representatives { reprs })
}

/// Port of the choice half of Gia_ManPerformDch (giaAig.c) and Dar_ManChoiceNew
/// (darScript.c): Gia_ManToAigSkip, Dch_ComputeChoices, Aig_ManDupDfsGuided,
/// Gia_ManFromAigChoices and Gia_ManTestChoices.
///
/// `miter` is Gia_ManChoiceMiter of `num_snapshots` snapshots: CO `k * num_snapshots + i` is
/// CO `k` of snapshot `i`, and snapshot 0 supplies the primary structure. Aig_ManChoiceLevel is
/// not ported because its levels do not survive Gia_ManFromAigChoices.
pub fn compute_choices<S: SatSolver>(
    miter: &Aig,
    num_snapshots: usize,
    params: &DchParams,
    new_solver: impl FnMut() -> S,
) -> Result<ChoiceAig, DchError> {
    let total = total::miter_to_total_aig(miter, num_snapshots)?;
    let reprs = compute_equivalences(&total, params, new_solver)?;
    let choices = choice::derive_choice_aig(&total, &reprs, params.skip_redundant_support);
    let guided = choice::dup_dfs(&choices);
    choice_aig::from_aig_choices(&guided)
}
