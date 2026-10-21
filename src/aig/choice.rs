//! Structural choices: an AIG plus a side table linking each var to the next member of its
//! choice class (GIA `pSibls`). Choice generators (`&dch` now) build a [`ChoiceAig`] and `&if`
//! maps over it.
//!
//! A class is a chain `head -> s1 -> s2 -> ...` over [`ChoiceAig::next`]. Invariants checked by
//! [`ChoiceAig::new`]:
//! - `next` has one entry per var; only AND vars link, and only to a lower AND var, so chains
//!   are acyclic and the head is the largest var of its class.
//! - Every var is linked to by at most one var, so classes are disjoint chains.
//! - Members other than the head have no fanout (Gia_ManTestChoices): AND fanins and COs refer
//!   only to heads, non-members, CIs and the constant. The mapper drops a member's trivial cut,
//!   so a fanout could not be mapped.
//! - No AND has a constant fanin or two fanins on the same var (the AIG is strashed).
//!
//! Not checked; `&if` relies on the first two:
//! - Members are functionally equal to the head up to complement: with `phase(v)` the value of
//!   `v` under the all-zero CI assignment, `v == head ^ (phase(v) ^ phase(head))`.
//! - No member's TFI, followed through fanins and chains, contains another member of its own
//!   class, so expanding choices creates no combinational loop.
//! - AND fanins are stored with the smaller literal first, as Gia_ManAppendAnd stores them.

use thiserror::Error;

use crate::aig::{Aig, Node, Var};

#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum ChoiceError {
    #[error("{links} choice links for an AIG with {vars} vars")]
    LinkCount { links: usize, vars: usize },
    #[error("choice link {from:?} -> {to:?} does not join two AND vars")]
    NotAnd { from: Var, to: Var },
    #[error("choice link {from:?} -> {to:?} does not point to a lower var")]
    NotDescending { from: Var, to: Var },
    #[error("var {to:?} is the choice successor of both {first:?} and {second:?}")]
    SharedSuccessor { to: Var, first: Var, second: Var },
    #[error("AND {var:?} is not strashed: it has a constant fanin or both fanins on one var")]
    NotStrashed { var: Var },
    #[error("choice member {var:?} has a fanout; only the class head may be referenced")]
    MemberReferenced { var: Var },
}

#[derive(Clone, Debug)]
pub struct ChoiceAig {
    aig: Aig,
    next: Vec<Option<Var>>,
}

impl ChoiceAig {
    pub fn new(aig: Aig, next: Vec<Option<Var>>) -> Result<ChoiceAig, ChoiceError> {
        if next.len() != aig.num_vars() {
            return Err(ChoiceError::LinkCount {
                links: next.len(),
                vars: aig.num_vars(),
            });
        }
        for var in aig.and_vars() {
            let Node::And { fanin0, fanin1 } = aig.node(var) else {
                unreachable!("and_vars yields ANDs");
            };
            if fanin0.var() == Var::CONST
                || fanin1.var() == Var::CONST
                || fanin0.var() == fanin1.var()
            {
                return Err(ChoiceError::NotStrashed { var });
            }
        }
        let mut predecessor: Vec<Option<Var>> = vec![None; next.len()];
        for (index, link) in next.iter().enumerate() {
            let Some(to) = *link else { continue };
            let from = Var::from_index(index);
            if to.index() >= aig.num_vars() || !aig.is_and(from) || !aig.is_and(to) {
                return Err(ChoiceError::NotAnd { from, to });
            }
            if to >= from {
                return Err(ChoiceError::NotDescending { from, to });
            }
            if let Some(first) = predecessor[to.index()] {
                return Err(ChoiceError::SharedSuccessor {
                    to,
                    first,
                    second: from,
                });
            }
            predecessor[to.index()] = Some(from);
        }
        let fanouts = aig.fanout_counts();
        for (index, predecessor) in predecessor.iter().enumerate() {
            if predecessor.is_some() && fanouts[index] > 0 {
                return Err(ChoiceError::MemberReferenced {
                    var: Var::from_index(index),
                });
            }
        }
        Ok(ChoiceAig { aig, next })
    }

    pub fn aig(&self) -> &Aig {
        &self.aig
    }

    /// The next lower member of `var`'s class.
    pub fn next(&self, var: Var) -> Option<Var> {
        self.next[var.index()]
    }

    pub(crate) fn links(&self) -> &[Option<Var>] {
        &self.next
    }
}
