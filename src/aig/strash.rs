//! Structurally hashed GIA construction (giaHash.c).
//!
//! Node numbering matters downstream (lowest-id representatives, highest-id decisions in the
//! circuit solvers), so nodes are created in the order ABC creates them.

use rustc_hash::FxHashMap;

use super::dup::{cleanup, cleanup_remap, copy_lit, has_dangling};
use super::{Aig, Lit, Node, Var};

/// An [`Aig`] under construction with a strash table (`Gia_ManHashAlloc`).
#[derive(Clone, Debug, Default)]
pub struct Strash {
    aig: Aig,
    table: FxHashMap<(Lit, Lit), Lit>,
}

impl Strash {
    pub fn new() -> Strash {
        Strash::default()
    }

    pub fn add_ci(&mut self) -> Lit {
        self.aig.add_ci()
    }

    pub fn add_co(&mut self, driver: Lit) {
        self.aig.add_co(driver);
    }

    /// Port of Gia_ManHashAnd (giaHash.c).
    pub fn and(&mut self, lit0: Lit, lit1: Lit) -> Lit {
        if lit0.var() == Var::CONST {
            return if lit0 == Lit::TRUE { lit1 } else { Lit::FALSE };
        }
        if lit1.var() == Var::CONST {
            return if lit1 == Lit::TRUE { lit0 } else { Lit::FALSE };
        }
        if lit0 == lit1 {
            return lit1;
        }
        if lit0 == !lit1 {
            return Lit::FALSE;
        }
        let key = if lit0 < lit1 {
            (lit0, lit1)
        } else {
            (lit1, lit0)
        };
        if let Some(&found) = self.table.get(&key) {
            return found;
        }
        let new = self.aig.append_and(key.0, key.1);
        self.table.insert(key, new);
        new
    }

    /// Port of Gia_ManHashXor (giaHash.c), the non-`fGiaSimple` three-AND form on regular
    /// literals.
    pub fn xor(&mut self, lit0: Lit, lit1: Lit) -> Lit {
        let complement = lit0.is_complemented() ^ lit1.is_complemented();
        let (reg0, reg1) = (lit0.regular(), lit1.regular());
        let temp0 = self.and(reg0, !reg1);
        let temp1 = self.and(reg1, !reg0);
        self.and(!temp0, !temp1).not_cond(!complement)
    }

    pub fn into_aig(self) -> Aig {
        self.aig
    }
}

/// Structural hashing as Gia_AigerReadFromMemory applies it while reading (Gia_ManHashAnd per
/// AND in var order, CIs kept in place), followed by the Gia_ManCleanup it runs when
/// Gia_ManHasDangling finds ANDs without fanout.
pub fn strash_and_cleanup(aig: &Aig) -> Aig {
    strash_and_cleanup_with_copies(aig).0
}

/// [`strash_and_cleanup`] with the copy of each var of `aig` (`vFileIds`), `None` where the
/// cleanup removed it.
pub fn strash_and_cleanup_with_copies(aig: &Aig) -> (Aig, Vec<Option<Lit>>) {
    let mut hashed = Strash::new();
    let mut copy: Vec<Option<Lit>> = vec![None; aig.num_vars()];
    copy[Var::CONST.index()] = Some(Lit::FALSE);
    for index in 1..aig.num_vars() {
        let var = Var::from_index(index);
        copy[index] = Some(match aig.node(var) {
            Node::Ci { .. } => hashed.add_ci(),
            Node::And { fanin0, fanin1 } => {
                hashed.and(copy_lit(&copy, fanin0), copy_lit(&copy, fanin1))
            }
            Node::Const => panic!("{var:?} is a second constant"),
        });
    }
    for &co in aig.cos() {
        hashed.add_co(copy_lit(&copy, co));
    }
    let hashed = hashed.into_aig();
    if has_dangling(&hashed) {
        let (cleaned, later) = cleanup(&hashed);
        cleanup_remap(&mut copy, &later);
        (cleaned, copy)
    } else {
        (hashed, copy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strash_and_cleanup_folds_every_constant_fanin() {
        let mut aig = Aig::new();
        let a = aig.add_ci();
        let b = aig.add_ci();
        let pass = aig.add_and(a, Lit::TRUE); // a
        let zero = aig.add_and(!pass, Lit::FALSE); // 0
        let chained = aig.add_and(!zero, b); // b
        let kept = aig.add_and(pass, !chained); // a & !b
        for co in [pass, !zero, chained, kept] {
            aig.add_co(co);
        }
        let hashed = strash_and_cleanup(&aig);
        assert_eq!(hashed.num_ands(), 1);
        assert_eq!(
            hashed.node(Var::from_index(3)),
            Node::And {
                fanin0: a,
                fanin1: !b
            }
        );
        let raw: Vec<u32> = hashed.cos().iter().map(|l| l.raw()).collect();
        assert_eq!(raw, vec![2, 1, 4, 6]);
    }
}
