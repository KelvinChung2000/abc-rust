//! Equivalences over the vars of one AIG.
//!
//! [`EquivClasses`] are candidate classes as ABC keeps them in `pReprs` and `pNexts`: each member
//! points at its class head, and the members are chained in increasing var order starting at the
//! head. Constant candidates point at [`Repr::Const`] and are not chained. [`Representatives`] are
//! proved equivalences as a combinational engine returns them, and [`equiv_reduce`] merges them.

use crate::aig::dup::{copy_lit, dup};
use crate::aig::strash::Strash;
use crate::aig::{Aig, Lit, Var};

/// Representative of a var (ABC's `iRepr`: `GIA_VOID`, `0` or a node id).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Repr {
    /// No representative: the var is a class head or in no class.
    None,
    /// Candidate for constant 0 (up to its phase).
    Const,
    /// Member of the class whose head is this var. The head is smaller than the member.
    Node(Var),
}

#[derive(Clone, Debug)]
pub struct EquivClasses {
    repr: Vec<Repr>,
    next: Vec<Option<Var>>,
}

impl EquivClasses {
    /// Classes over `num_vars` vars, each in no class.
    pub fn new(num_vars: usize) -> EquivClasses {
        EquivClasses {
            repr: vec![Repr::None; num_vars],
            next: vec![None; num_vars],
        }
    }

    pub fn num_vars(&self) -> usize {
        self.repr.len()
    }

    pub fn repr(&self, var: Var) -> Repr {
        self.repr[var.index()]
    }

    pub fn set_repr(&mut self, var: Var, repr: Repr) {
        if let Repr::Node(head) = repr {
            assert!(
                head < var,
                "class head {head:?} must precede member {var:?}"
            );
        }
        self.repr[var.index()] = repr;
    }

    pub fn next(&self, var: Var) -> Option<Var> {
        self.next[var.index()]
    }

    pub fn set_next(&mut self, var: Var, next: Option<Var>) {
        self.next[var.index()] = next;
    }

    /// `Gia_ObjReprObj`: the representative var, `Var::CONST` for a constant candidate.
    pub fn representative(&self, var: Var) -> Option<Var> {
        match self.repr(var) {
            Repr::None => None,
            Repr::Const => Some(Var::CONST),
            Repr::Node(head) => Some(head),
        }
    }

    /// `Gia_ObjReprSelf`: the representative, or `var` itself when it has none.
    pub fn repr_self(&self, var: Var) -> Var {
        self.representative(var).unwrap_or(var)
    }

    /// `Gia_ObjIsConst`.
    pub fn is_const(&self, var: Var) -> bool {
        self.repr(var) == Repr::Const
    }

    /// `Gia_ObjIsHead`.
    pub fn is_head(&self, var: Var) -> bool {
        self.repr(var) == Repr::None && self.next(var).is_some()
    }

    /// `Gia_ObjIsTail`.
    pub fn is_tail(&self, var: Var) -> bool {
        matches!(self.repr(var), Repr::Node(_)) && self.next(var).is_none()
    }

    /// `Gia_ObjIsClass`: head or member of a non-constant class.
    pub fn is_class(&self, var: Var) -> bool {
        matches!(self.repr(var), Repr::Node(_)) || self.next(var).is_some()
    }

    /// Members of the class headed by `head`, the head first (`Gia_ClassForEachObj`).
    ///
    /// # Panics
    /// If `head` is not a class head.
    pub fn class_members(&self, head: Var) -> Vec<Var> {
        assert!(self.is_head(head), "{head:?} is not a class head");
        let mut members = vec![head];
        let mut cur = self.next(head);
        while let Some(var) = cur {
            members.push(var);
            cur = self.next(var);
        }
        members
    }

    /// Class heads in increasing var order (`Gia_ManForEachClass`).
    pub fn heads(&self) -> impl Iterator<Item = Var> + '_ {
        (1..self.num_vars())
            .map(Var::from_index)
            .filter(|&v| self.is_head(v))
    }

    /// Port of Cec_ManSimClassRemoveOne (cecClass.c): takes `var` out of its class or out of
    /// the constant candidates.
    pub fn remove_one(&mut self, var: Var) {
        if self.is_const(var) {
            self.set_repr(var, Repr::None);
            return;
        }
        if !self.is_class(var) {
            return;
        }
        let head = match self.repr(var) {
            Repr::Node(head) => head,
            Repr::None => var,
            Repr::Const => unreachable!("constant candidates were handled above"),
        };
        let rest: Vec<Var> = self
            .class_members(head)
            .into_iter()
            .filter(|&m| m != var)
            .collect();
        self.create_class(&rest);
        self.create_class(&[var]);
    }

    /// Port of Cec_ManSimClassCreate (cecClass.c): makes `members` (increasing) one class.
    pub fn create_class(&mut self, members: &[Var]) {
        let (&head, rest) = members
            .split_first()
            .expect("a class has at least one member");
        self.set_repr(head, Repr::None);
        let mut prev = head;
        for &member in rest {
            self.set_repr(member, Repr::Node(head));
            self.set_next(prev, Some(member));
            prev = member;
        }
        self.set_next(prev, None);
    }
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
    /// `reprs[v]` is the representative literal of var `v`; each must precede its var.
    pub(crate) fn new(reprs: Vec<Option<Lit>>) -> Representatives {
        Representatives { reprs }
    }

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
