//! `&sweep`: SAT-sweeping-based merging of equivalent nodes (Abc_CommandAbc9Sweep, abc.c;
//! giaSweep.c), on the Dch_ComputeEquivalences engine of `proof::dch`.

pub mod equiv;

use thiserror::Error;

use crate::design::sweep::{Engine, sweep_with_boxes};
use crate::design::{Design, DesignError};
use crate::proof::dch::{DchError, DchParams, compute_equivalences};
use crate::sat::SatSolver;

use equiv::equiv_reduce;

#[derive(Debug, Error)]
pub enum SweepError {
    #[error("equivalence computation failed")]
    Equivalences(#[from] DchError),
    /// ABC prints the message and keeps the AIG; Gia_ManSweepWithBoxes returning NULL (boxes
    /// out of topological order) has the same effect.
    #[error(transparent)]
    Design(#[from] DesignError),
}

/// Port of Abc_CommandAbc9Sweep (abc.c) after option parsing: Gia_ManSweepWithBoxes when the
/// design has boxes, Gia_ManFraigSweepSimple otherwise. `params` defaults to
/// Dch_ManSetDefaultParams, which `&sweep` uses unless `-W`, `-C`, `-S` or `-t` is given.
pub fn sweep<S: SatSolver>(
    design: &Design,
    params: &DchParams,
    mut new_solver: impl FnMut() -> S,
) -> Result<Design, SweepError> {
    if design.box_num() == 0 {
        return fraig_sweep_simple(design, params, new_solver);
    }
    let mut compute = |aig: &crate::aig::Aig| {
        compute_equivalences(aig, params, &mut new_solver).map_err(SweepError::from)
    };
    sweep_with_boxes(design, Engine::Comb(&mut compute))
}

/// Port of Gia_ManFraigSweepSimple (giaSweep.c).
///
/// # Panics
/// If the design has boxes.
fn fraig_sweep_simple<S: SatSolver>(
    design: &Design,
    params: &DchParams,
    new_solver: impl FnMut() -> S,
) -> Result<Design, SweepError> {
    assert_eq!(
        design.box_num(),
        0,
        "Gia_ManFraigSweepSimple takes no boxes"
    );
    let reprs = compute_equivalences(design.aig(), params, new_solver)?;
    let reduced = equiv_reduce(design.aig(), &reprs);
    Ok(design
        .with_aig(reduced)
        .expect("the swept AIG keeps the CI and CO counts"))
}
