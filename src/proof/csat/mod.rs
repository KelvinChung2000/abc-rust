//! Circuit-based SAT solvers that work directly on an [`Aig`](crate::aig::Aig) without CNF.
//!
//! [`cbs`] ports ABC's `giaCSat.c` and [`tas`] ports `giaCTas.c`. Both take a combinational
//! miter and decide, CO by CO, whether the CO can be driven to 1.

pub mod cbs;
pub mod tas;

/// Value of one miter CI in a counter-example.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct CiValue {
    /// Position of the CI in [`Aig::cis`](crate::aig::Aig::cis).
    pub ci: usize,
    pub value: bool,
}

/// Result of asking whether one miter CO can be 1.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CoOutcome {
    /// The CO is constant 0 (ABC status 1).
    Proved,
    /// An assignment of the listed CIs drives the CO to 1 (ABC status 0). The order is the order
    /// in which the solver reports the model; a constant-1 CO has an empty assignment.
    Disproved(Vec<CiValue>),
    /// The conflict limit was reached (ABC status -1).
    Undecided,
}
