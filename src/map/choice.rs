//! Structural choices as `&if` reads them: an AIG plus per-var links to the next equivalent node
//! (GIA `pSibls`, as produced by `&dch`).
//!
//! Invariants checked by [`ChoiceAig::new`]:
//! - `next` has one entry per var; only AND vars link, and only to a lower AND var, so chains
//!   are acyclic and run from the class representative (the highest var) downwards.
//! - Every var is linked to by at most one var, so classes are disjoint chains.
//! - Members other than the head have no fanout (`Dch_DeriveChoiceAigNode` adds only
//!   unreferenced nodes); the mapper drops their trivial cut, so a fanout could not be mapped.
//! - No AND has a constant fanin or two fanins on the same var (the AIG is strashed).
//!
//! Not checked: the members of a class are functionally equivalent up to complement.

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
