//! Port of ABC's `&scorr` as Yosys `abc9` invokes it (no flags).

pub mod correspondence;
pub mod resim;
pub mod sim;
pub mod spec_reduce;

use thiserror::Error;

use crate::aig::seq::SeqAig;
use crate::design::sweep::{Engine, sweep_with_boxes};
use crate::design::{Design, DesignError};
use correspondence::{CorrParams, correspondence_classes};

#[derive(Error, Clone, PartialEq, Debug)]
pub enum ScorrError {
    #[error("signal correspondence needs registers, but the AIG has none")]
    NotSequential,
    #[error(
        "class refinement did not converge in {iterations} iterations; ABC would continue with classes that may be wrong"
    )]
    RefinementUnfinished { iterations: usize },
    #[error(transparent)]
    Design(#[from] DesignError),
}

#[derive(Clone, Debug)]
pub enum ScorrOutcome {
    /// "The network is combinational." The design is returned unchanged.
    Combinational(Design),
    /// The design after Gia_ManSweepWithBoxes.
    Swept(Design),
}

/// Port of Abc_CommandAbc9Scorr (abc.c): sweeps a design with flop boxes, and leaves any other
/// design alone. The plain-register branch (`Cec_ManLSCorrespondence`) cannot arise from an XAIG
/// and is not ported.
pub fn scorr(design: Design, params: &CorrParams) -> Result<ScorrOutcome, ScorrError> {
    if design.box_num() == 0 || design.reg_box_num() == 0 {
        return Ok(ScorrOutcome::Combinational(design));
    }
    let mut compute = |seq: &SeqAig| correspondence_classes(seq, params);
    let swept = sweep_with_boxes(&design, Engine::Seq(&mut compute))?;
    Ok(ScorrOutcome::Swept(swept))
}
