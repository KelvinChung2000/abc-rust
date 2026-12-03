use std::num::NonZeroU32;

use crate::aig::dup::{copy_lit, start_values};
use crate::aig::equiv::{Representatives, equiv_reduce};
use crate::aig::strash::Strash;
use crate::aig::{Aig, Lit, Node, Var};
use crate::design::dup::Collapsed;
use crate::design::{ObjIdMap, SpecLit};
use crate::proof::dch::{DchParams, compute_equivalences};
use crate::sat::{BatSat, SatLit, SatOutcome, SatSolver, SatVar};

use super::{Spec, VerifyError};

pub(super) struct CombMiter {
    aig: Aig,
    spec: Vec<Option<Lit>>,
    implementation: Vec<Option<Lit>>,
}

fn copy_ands(src: &Aig, values: &mut [Option<Lit>], new: &mut Strash) {
    for var in src.and_vars() {
        let (fanin0, fanin1) = src.fanins(var);
        values[var.index()] = Some(new.and(copy_lit(values, fanin0), copy_lit(values, fanin1)));
    }
}

/// Port of Gia_ManMiter (giaDup.c) with `fDualOut = 1`, `fSeq = 0`.
pub(super) fn comb_miter(spec: &Aig, implementation: &Aig) -> CombMiter {
    assert_eq!(spec.cis().len(), implementation.cis().len(), "CI counts");
    assert_eq!(spec.cos().len(), implementation.cos().len(), "CO counts");
    let mut new = Strash::new();
    let mut spec_values = start_values(spec.num_vars());
    let mut impl_values = start_values(implementation.num_vars());
    for (&spec_ci, &impl_ci) in spec.cis().iter().zip(implementation.cis()) {
        let ci = new.add_ci();
        spec_values[spec_ci.index()] = Some(ci);
        impl_values[impl_ci.index()] = Some(ci);
    }
    copy_ands(spec, &mut spec_values, &mut new);
    copy_ands(implementation, &mut impl_values, &mut new);
    for (&spec_co, &impl_co) in spec.cos().iter().zip(implementation.cos()) {
        new.add_co(copy_lit(&spec_values, spec_co));
        new.add_co(copy_lit(&impl_values, impl_co));
    }
    CombMiter {
        aig: new.into_aig(),
        spec: spec_values,
        implementation: impl_values,
    }
}

struct Cnf<'a> {
    aig: &'a Aig,
    solver: BatSat,
    vars: Vec<Option<SatVar>>,
}

impl<'a> Cnf<'a> {
    fn new(aig: &'a Aig) -> Cnf<'a> {
        let mut solver = BatSat::default();
        let constant = solver.new_var();
        solver.add_clause(&[SatLit::new(constant, true)]);
        let mut vars = vec![None; aig.num_vars()];
        vars[Var::CONST.index()] = Some(constant);
        Cnf { aig, solver, vars }
    }

    fn lit(&mut self, lit: Lit) -> SatLit {
        let mut cone = Vec::new();
        let mut stack = vec![lit.var()];
        while let Some(var) = stack.pop() {
            if self.vars[var.index()].is_some() {
                continue;
            }
            let var_index = var.index();
            self.vars[var_index] = Some(self.solver.new_var());
            if let Node::And { fanin0, fanin1 } = self.aig.node(var) {
                cone.push(var);
                stack.push(fanin0.var());
                stack.push(fanin1.var());
            }
        }
        cone.sort_unstable();
        for var in cone {
            let (fanin0, fanin1) = self.aig.fanins(var);
            let out = self.sat_lit(Lit::new(var, false));
            let (a, b) = (self.sat_lit(fanin0), self.sat_lit(fanin1));
            self.solver.add_clause(&[!out, a]);
            self.solver.add_clause(&[!out, b]);
            self.solver.add_clause(&[out, !a, !b]);
        }
        self.sat_lit(lit)
    }

    fn sat_lit(&self, lit: Lit) -> SatLit {
        let var = self.vars[lit.var().index()].expect("the cone is encoded");
        SatLit::new(var, lit.is_complemented())
    }

    fn differ(&mut self, a: Lit, b: Lit, conflict_limit: NonZeroU32) -> SatOutcome {
        let (a, b) = (self.lit(a), self.lit(b));
        let select = SatLit::positive(self.solver.new_var());
        self.solver.add_clause(&[!select, a, b]);
        self.solver.add_clause(&[!select, !a, !b]);
        self.solver
            .solve(&[select], Some(u64::from(conflict_limit.get())))
    }
}

/// Port of Cec_ManVerify (cecCec.c) as Gia_ManVerifyWithBoxes calls it.
pub(super) fn prove(
    miter: &CombMiter,
    conflict_limit: NonZeroU32,
) -> Result<Representatives, VerifyError> {
    let params = DchParams {
        conflict_limit: Some(u64::from(conflict_limit.get())),
        ..DchParams::default()
    };
    let reprs = compute_equivalences(&miter.aig, &params, BatSat::default)?;
    let reduced = equiv_reduce(&miter.aig, &reprs);
    let mut cnf = Cnf::new(&reduced);
    for (output, &[spec, implementation]) in reduced.cos().as_chunks::<2>().0.iter().enumerate() {
        if spec == implementation {
            continue;
        }
        match cnf.differ(spec, implementation, conflict_limit) {
            SatOutcome::Unsat => {}
            SatOutcome::Sat => return Err(VerifyError::NotEquivalent { output }),
            SatOutcome::Undecided => {
                return Err(VerifyError::Undecided {
                    output,
                    conflict_limit,
                });
            }
        }
    }
    Ok(reprs)
}

fn root(reprs: &Representatives, mut lit: Lit) -> Lit {
    while let Some(repr) = reprs.lit(lit.var()) {
        lit = repr.not_cond(lit.is_complemented());
    }
    lit
}

fn copy_through(values: &[Option<Lit>], lit: Lit) -> Option<Lit> {
    values[lit.var().index()].map(|copy| copy.not_cond(lit.is_complemented()))
}

pub(super) struct Sides<'a> {
    pub spec: &'a Collapsed,
    pub implementation: &'a Collapsed,
}

/// Port of Gia_ManVerifyFindNameMapping (giaTim.c).
pub(super) fn name_mapping(
    spec: &Spec,
    sides: &Sides<'_>,
    miter: &CombMiter,
    reprs: &Representatives,
) -> ObjIdMap {
    let mut by_class: Vec<Option<SpecLit>> = vec![None; miter.aig.num_vars()];
    for (object, &copy) in spec.file_copies.iter().enumerate() {
        let class = copy
            .and_then(|lit| copy_through(&sides.spec.values, lit))
            .and_then(|lit| copy_through(&miter.spec, lit))
            .map(|lit| root(reprs, lit));
        if let Some(class) = class {
            by_class[class.var().index()] = Some(SpecLit::new(object, class.is_complemented()));
        }
    }
    let vars = sides
        .implementation
        .values
        .iter()
        .map(|&copy| {
            let class = root(reprs, copy_through(&miter.implementation, copy?)?);
            by_class[class.var().index()].map(|lit| lit.not_cond(class.is_complemented()))
        })
        .collect();
    let first_spec_co = spec.file_copies.len();
    let mut by_co: Vec<Option<SpecLit>> = vec![None; miter.aig.cos().len() / 2];
    for (k, &collapsed) in sides.spec.cos.iter().enumerate() {
        if let Some(collapsed) = collapsed {
            by_co[collapsed] = Some(SpecLit::new(first_spec_co + k, false));
        }
    }
    let cos = sides
        .implementation
        .cos
        .iter()
        .map(|&collapsed| collapsed.and_then(|c| by_co[c]))
        .collect();
    ObjIdMap { vars, cos }
}
