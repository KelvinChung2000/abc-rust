//! k-induction signal correspondence on a sequential AIG (`Cec_ManLSCorrespondenceClasses` in
//! `cecCorr.c`).
//!
//! `&scorr`'s defaults select the circuit-based provers (`fUseCSat = 1` in
//! `Cec_ManCorSetDefaultParams`): Cbs for the inductive step and Tas for the base case.

use super::ScorrError;
use super::resim::{cex_store, check_refinements, resimulate_counter_examples};
use super::sim::SeqSimulator;
use super::spec_reduce::{spec_reduce_init, spec_reduce_rings};
use crate::aig::equiv::EquivClasses;
use crate::aig::random::Random;
use crate::aig::seq::SeqAig;
use crate::proof::csat::{cbs, tas};

/// Parameters of `&scorr` that reach the correspondence engine. `Default` is ABC's
/// `Cec_ManCorSetDefaultParams` and `Cec_ManSimSetDefaultParams` as `&scorr` uses them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorrParams {
    /// Time frames in the inductive step (`-F`, `nFrames`).
    pub frames: usize,
    /// Conflict limit of both circuit provers (`-C`, `nBTLimit`).
    pub conflict_limit: u32,
    /// Simulation words (`nWords`).
    pub sim_words: usize,
    /// Rounds of random simulation after class preparation (`Cec_ParSim_t::nRounds`; `&scorr`
    /// does not override it with its own `nRounds`).
    pub sim_rounds: usize,
    /// Extra frames simulated when resimulating inductive counter-examples (`nAddFrames`).
    pub add_frames: usize,
    /// Refinement iterations before giving up (`nIterMax`).
    pub max_iterations: usize,
}

impl Default for CorrParams {
    fn default() -> Self {
        CorrParams {
            frames: 1,
            conflict_limit: 100,
            sim_words: 15,
            sim_rounds: 20,
            add_frames: 1,
            max_iterations: 100_000,
        }
    }
}

/// Port of Cec_ManLSCorrespondenceClasses (cecCorr.c) with `&scorr`'s defaults: signal (not
/// latch-only) correspondence, implication rings, circuit-based provers, BMC base case first,
/// no step or stagnation limits.
pub fn correspondence_classes(
    seq: &SeqAig,
    params: &CorrParams,
) -> Result<EquivClasses, ScorrError> {
    if seq.num_regs() == 0 {
        return Err(ScorrError::NotSequential);
    }
    let mut rng = Random::reset();
    let mut sim = SeqSimulator::new(seq, params.sim_words);
    let mut classes = sim.prepare_classes(&mut rng);
    sim.refine_classes(&mut classes, params.sim_rounds, &mut rng);
    // fRunBmcFirst with !fLatchCorr.
    correspondence_bmc(seq, &mut classes, params, &mut rng);
    for _ in 0..params.max_iterations {
        let srm = spec_reduce_rings(seq, &classes, params.frames);
        assert_eq!(
            srm.miter.cis().len(),
            seq.num_regs() + (params.frames + 1) * seq.num_pis(),
            "SRM CIs are the registers and the PIs of every frame"
        );
        if srm.miter.cos().is_empty() {
            return Ok(classes);
        }
        let outcomes = cbs::solve_miter_nc(&srm.miter, params.conflict_limit);
        let store = cex_store(&outcomes);
        if store.is_empty() {
            return Ok(classes);
        }
        resimulate_counter_examples(
            &mut sim,
            seq,
            &mut classes,
            &store,
            params.frames + 1 + params.add_frames,
            params.sim_words,
            &mut rng,
        );
        check_refinements(&mut classes, &outcomes, &srm.pairs);
    }
    Err(ScorrError::RefinementUnfinished {
        iterations: params.max_iterations,
    })
}

/// Port of Cec_ManLSCorrespondenceBmc (cecCorr.c) with no prefix (`nPrefs = 0`): refines the
/// classes until every candidate holds in the first `frames` frames from the zero state, as far
/// as Tas decides.
fn correspondence_bmc(
    seq: &SeqAig,
    classes: &mut EquivClasses,
    params: &CorrParams,
    rng: &mut Random,
) {
    let mut sim = SeqSimulator::new(seq, params.sim_words);
    loop {
        let srm = spec_reduce_init(seq, classes, params.frames);
        if srm.miter.cos().is_empty() {
            return;
        }
        let outcomes = tas::solve_miter_nc(&srm.miter, params.conflict_limit);
        let store = cex_store(&outcomes);
        if store.is_empty() {
            return;
        }
        resimulate_counter_examples(
            &mut sim,
            seq,
            classes,
            &store,
            params.frames + 1,
            params.sim_words,
            rng,
        );
        check_refinements(classes, &outcomes, &srm.pairs);
    }
}
