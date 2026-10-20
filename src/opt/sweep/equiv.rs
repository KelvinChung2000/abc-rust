//! Equivalence-class reduction (giaEquiv.c) for the `&sweep` path.

use crate::aig::{Aig, Lit, Var};

use crate::aig::dup::{copy_lit, dup};
use crate::aig::strash::Strash;
use crate::proof::dch::Representatives;

/// Port of Gia_ManEquivReduce (giaEquiv.c) with `fUseAll = 1`, `fDualOut = 0`, `fSkipPhase = 0`:
/// every node with a representative is replaced by it, phase-corrected.
///
/// # Panics
/// If `reprs` does not cover every var of `aig`.
pub fn equiv_reduce(aig: &Aig, reprs: &Representatives) -> Aig {
    assert_eq!(
        reprs.len(),
        aig.num_vars(),
        "representatives cover {} vars, the AIG has {}",
        reprs.len(),
        aig.num_vars()
    );
    if !reprs.has_any() {
        return dup(aig);
    }
    let phase = aig.phases();
    let mut new = Strash::new();
    let mut values: Vec<Option<Lit>> = vec![None; aig.num_vars()];
    values[0] = Some(Lit::FALSE);
    for &ci in aig.cis() {
        values[ci.index()] = Some(new.add_ci());
    }
    let mut reducer = Reducer {
        aig,
        reprs,
        phase: &phase,
        values: &mut values,
        new: &mut new,
    };
    for &co in aig.cos() {
        reducer.reduce(co.var());
    }
    for &co in aig.cos() {
        new.add_co(copy_lit(&values, co));
    }
    new.into_aig()
}

struct Reducer<'a> {
    aig: &'a Aig,
    reprs: &'a Representatives,
    phase: &'a [bool],
    values: &'a mut [Option<Lit>],
    new: &'a mut Strash,
}

impl Reducer<'_> {
    /// Port of Gia_ManEquivReduce_rec (giaEquiv.c).
    fn reduce(&mut self, var: Var) {
        if let Some(repr) = self.reprs.var(var) {
            self.reduce(repr);
            let repr_value = self.values[repr.index()].expect("repr was just reduced");
            self.values[var.index()] =
                Some(repr_value.not_cond(self.phase[repr.index()] ^ self.phase[var.index()]));
            return;
        }
        if self.values[var.index()].is_some() {
            return;
        }
        let (f0, f1) = self.aig.fanins(var);
        self.reduce(f0.var());
        self.reduce(f1.var());
        let lit = self
            .new
            .and(copy_lit(self.values, f0), copy_lit(self.values, f1));
        self.values[var.index()] = Some(lit);
    }
}
