//! Counter-examples from the SRM provers and their resimulation on the sequential AIG
//! (`cecCorr.c`, `Cec_ManSatAddToStore` in `cecSolve.c`).

use super::sim::{SeqSimulator, SimMatrix};
use super::spec_reduce::CandidatePair;
use crate::aig::equiv::{EquivClasses, Repr};
use crate::aig::random::Random;
use crate::aig::seq::SeqAig;
use crate::proof::csat::{CiValue, CoOutcome};

/// One entry of ABC's `vCexStore`: a timed-out CO or an assignment of SRM CIs.
#[derive(Clone, Debug)]
pub enum CexRecord {
    Timeout,
    Pattern(Vec<CiValue>),
}

/// Port of Cec_ManSatAddToStore (cecSolve.c) over a whole miter: proved COs add nothing.
pub fn cex_store(outcomes: &[CoOutcome]) -> Vec<CexRecord> {
    outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            CoOutcome::Proved => None,
            CoOutcome::Disproved(values) => Some(CexRecord::Pattern(values.clone())),
            CoOutcome::Undecided => Some(CexRecord::Timeout),
        })
        .collect()
}

/// Port of Cec_ManStartSimInfo (cecCorr.c): zero register rows, random PI rows.
fn start_sim_info(info: &mut SimMatrix, num_regs: usize, rng: &mut Random) {
    for k in 0..num_regs {
        info.row_mut(k).fill(0);
    }
    for k in num_regs..info.num_rows() {
        for w in info.row_mut(k) {
            *w = rng.next_u32();
        }
    }
}

/// Port of Cec_ManLoadCounterExamplesTry (cecCorr.c): places `values` at bit `bit` unless a
/// pattern already placed there disagrees.
fn try_load(info: &mut SimMatrix, present: &mut SimMatrix, bit: usize, values: &[CiValue]) -> bool {
    if values
        .iter()
        .any(|v| present.bit(v.ci, bit) && info.bit(v.ci, bit) != v.value)
    {
        return false;
    }
    for v in values {
        present.set_bit(v.ci, bit, true);
        info.set_bit(v.ci, bit, v.value);
    }
    true
}

/// Port of Cec_ManLoadCounterExamples (cecCorr.c): packs patterns from `start` into bits 1.. of
/// `info`, first fit, and returns the index of the first record not consumed. A pattern that
/// fits nowhere is dropped, as in ABC; packing stops after a pattern lands on the last bit.
fn load_counter_examples(info: &mut SimMatrix, store: &[CexRecord], start: usize) -> usize {
    let num_bits = 32 * info.stride();
    let mut present = SimMatrix::zeroed(info.num_rows(), info.stride());
    let mut next = start;
    while next < store.len() {
        let record = &store[next];
        next += 1;
        let CexRecord::Pattern(values) = record else {
            continue;
        };
        if values.is_empty() {
            continue;
        }
        let bit = (1..num_bits)
            .find(|&bit| try_load(info, &mut present, bit, values))
            .unwrap_or(num_bits);
        if bit == num_bits - 1 {
            break;
        }
    }
    next
}

/// Port of Gia_ManCorrCreateRemapping (cecCorr.c): (representative register, register) for
/// every RO whose representative is another RO. Such ROs share one SRM CI.
fn register_remapping(seq: &SeqAig, classes: &EquivClasses) -> Vec<(usize, usize)> {
    seq.ros()
        .iter()
        .enumerate()
        .filter_map(|(reg, &ro)| match classes.repr(ro) {
            Repr::Node(head) => {
                let repr_reg = seq
                    .ro_index(head)
                    .unwrap_or_else(|| panic!("RO {ro:?} has the non-RO representative {head:?}"));
                Some((repr_reg, reg))
            }
            Repr::None | Repr::Const => None,
        })
        .collect()
}

/// Port of Gia_ManCorrPerformRemapping (cecCorr.c).
fn perform_remapping(pairs: &[(usize, usize)], info: &mut SimMatrix) {
    for &(repr_reg, reg) in pairs {
        assert!(
            info.row(reg).iter().all(|&w| w == 0),
            "register {reg} shares its SRM CI with register {repr_reg} and cannot carry its own values"
        );
        let words = info.row(repr_reg).to_vec();
        info.row_mut(reg).copy_from_slice(&words);
    }
}

/// Port of Cec_ManResimulateCounterExamples (cecCorr.c): resimulates the patterns over `frames`
/// frames, packing as many per batch as fit.
pub fn resimulate_counter_examples(
    sim: &mut SeqSimulator<'_>,
    seq: &SeqAig,
    classes: &mut EquivClasses,
    store: &[CexRecord],
    frames: usize,
    words: usize,
    rng: &mut Random,
) {
    let pairs = register_remapping(seq, classes);
    let mut info = SimMatrix::zeroed(seq.num_regs() + seq.num_pis() * frames, words);
    let mut start = 0;
    while start < store.len() {
        start_sim_info(&mut info, seq.num_regs(), rng);
        start = load_counter_examples(&mut info, store, start);
        perform_remapping(&pairs, &mut info);
        sim.resimulate(&info, frames, classes);
    }
}

/// Port of Gia_ManCheckRefinements (cecCorr.c): a pair whose CO timed out is split.
pub fn check_refinements(
    classes: &mut EquivClasses,
    outcomes: &[CoOutcome],
    pairs: &[CandidatePair],
) {
    assert_eq!(outcomes.len(), pairs.len(), "one outcome per SRM CO");
    for (outcome, pair) in outcomes.iter().zip(pairs) {
        if *outcome == CoOutcome::Undecided {
            classes.remove_one(pair.member);
        }
    }
}
