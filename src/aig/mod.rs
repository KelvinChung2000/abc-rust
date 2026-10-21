//! And-inverter graph held in an index-based arena (the GIA layout).

pub mod choice;
pub mod dup;
pub mod equiv;
pub mod random;
pub mod seq;
pub mod strash;

use std::ops::Not;

/// A node index. Var 0 is the constant-false node.
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Var(u32);

impl Var {
    pub const CONST: Var = Var(0);

    pub fn index(self) -> usize {
        self.0 as usize
    }

    pub fn from_index(index: usize) -> Var {
        Var(u32::try_from(index).expect("AIG var index exceeds u32"))
    }
}

/// A var with a complement bit, encoded as `2 * var + complement` as in AIGER.
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Lit(u32);

impl Lit {
    pub const FALSE: Lit = Lit(0);
    pub const TRUE: Lit = Lit(1);

    pub fn new(var: Var, complemented: bool) -> Lit {
        Lit((var.0 << 1) | u32::from(complemented))
    }

    pub fn var(self) -> Var {
        Var(self.0 >> 1)
    }

    pub fn is_complemented(self) -> bool {
        self.0 & 1 == 1
    }

    pub fn raw(self) -> u32 {
        self.0
    }

    pub fn from_raw(raw: u32) -> Lit {
        Lit(raw)
    }

    /// `Abc_LitNotCond`.
    pub fn not_cond(self, complement: bool) -> Lit {
        Lit(self.0 ^ u32::from(complement))
    }

    /// `Abc_LitRegular`.
    pub fn regular(self) -> Lit {
        Lit(self.0 & !1)
    }
}

impl Not for Lit {
    type Output = Lit;

    fn not(self) -> Lit {
        Lit(self.0 ^ 1)
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Node {
    Const,
    Ci { position: usize },
    And { fanin0: Lit, fanin1: Lit },
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum NodeKind {
    Const,
    Ci { position: usize },
    And,
}

/// Struct-of-arrays AIG. Every AND's var is greater than its fanins' vars.
#[derive(Clone, Debug)]
pub struct Aig {
    kinds: Vec<NodeKind>,
    fanin0: Vec<Lit>,
    fanin1: Vec<Lit>,
    cis: Vec<Var>,
    cos: Vec<Lit>,
    num_ands: usize,
}

impl Default for Aig {
    fn default() -> Self {
        Aig::new()
    }
}

impl Aig {
    pub fn new() -> Aig {
        Aig {
            kinds: vec![NodeKind::Const],
            fanin0: vec![Lit::FALSE],
            fanin1: vec![Lit::FALSE],
            cis: Vec::new(),
            cos: Vec::new(),
            num_ands: 0,
        }
    }

    fn push(&mut self, kind: NodeKind, fanin0: Lit, fanin1: Lit) -> Lit {
        let var = Var::from_index(self.kinds.len());
        self.kinds.push(kind);
        self.fanin0.push(fanin0);
        self.fanin1.push(fanin1);
        Lit::new(var, false)
    }

    pub fn add_ci(&mut self) -> Lit {
        let position = self.cis.len();
        let lit = self.push(NodeKind::Ci { position }, Lit::FALSE, Lit::FALSE);
        self.cis.push(lit.var());
        lit
    }

    /// Appends an AND without simplification or structural hashing.
    ///
    /// # Panics
    /// If either fanin refers to a var that does not exist yet.
    pub fn add_and(&mut self, fanin0: Lit, fanin1: Lit) -> Lit {
        let next = self.kinds.len();
        assert!(
            fanin0.var().index() < next && fanin1.var().index() < next,
            "add_and fanins {fanin0:?}, {fanin1:?} must refer to existing vars (< {next})"
        );
        self.num_ands += 1;
        self.push(NodeKind::And, fanin0, fanin1)
    }

    /// Port of Gia_ManAppendAnd (gia.h): the smaller literal becomes fanin 0.
    ///
    /// # Panics
    /// If both fanins have the same var, as ABC asserts.
    pub fn append_and(&mut self, lit0: Lit, lit1: Lit) -> Lit {
        assert_ne!(
            lit0.var(),
            lit1.var(),
            "Gia_ManAppendAnd needs two distinct fanin vars"
        );
        if lit0 < lit1 {
            self.add_and(lit0, lit1)
        } else {
            self.add_and(lit1, lit0)
        }
    }

    /// Port of Gia_ManAppendAnd2 (gia.h): constant and duplicate folding, no hashing.
    pub fn append_and2(&mut self, lit0: Lit, lit1: Lit) -> Lit {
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
        self.append_and(lit0, lit1)
    }

    /// # Panics
    /// If the driver refers to a var that does not exist.
    pub fn add_co(&mut self, driver: Lit) {
        assert!(
            driver.var().index() < self.kinds.len(),
            "add_co driver {driver:?} must refer to an existing var"
        );
        self.cos.push(driver);
    }

    pub fn node(&self, var: Var) -> Node {
        let i = var.index();
        match self.kinds[i] {
            NodeKind::Const => Node::Const,
            NodeKind::Ci { position } => Node::Ci { position },
            NodeKind::And => Node::And {
                fanin0: self.fanin0[i],
                fanin1: self.fanin1[i],
            },
        }
    }

    /// Fanins of an AND in GIA order (`Gia_ObjFanin0`, `Gia_ObjFanin1`): the smaller literal
    /// first, as Gia_ManAppendAnd stores them. [`Aig::add_and`] keeps the order given, which
    /// the XAIG reader uses for AIGER's `rhs0 >= rhs1`.
    ///
    /// # Panics
    /// If `var` is not an AND.
    pub fn fanins(&self, var: Var) -> (Lit, Lit) {
        let i = var.index();
        assert!(
            self.kinds[i] == NodeKind::And,
            "{var:?} is {:?}, not an AND",
            self.kinds[i]
        );
        let (f0, f1) = (self.fanin0[i], self.fanin1[i]);
        if f0 <= f1 { (f0, f1) } else { (f1, f0) }
    }

    /// CI position of `var`, `None` when it is not a CI (`Gia_ObjCioId` of a CI).
    pub fn ci_position(&self, var: Var) -> Option<usize> {
        match self.kinds[var.index()] {
            NodeKind::Ci { position } => Some(position),
            _ => None,
        }
    }

    pub fn is_and(&self, var: Var) -> bool {
        self.kinds[var.index()] == NodeKind::And
    }

    pub fn is_ci(&self, var: Var) -> bool {
        matches!(self.kinds[var.index()], NodeKind::Ci { .. })
    }

    /// Number of vars, including the constant.
    pub fn num_vars(&self) -> usize {
        self.kinds.len()
    }

    pub fn num_ands(&self) -> usize {
        self.num_ands
    }

    pub fn cis(&self) -> &[Var] {
        &self.cis
    }

    pub fn cos(&self) -> &[Lit] {
        &self.cos
    }

    pub fn and_vars(&self) -> impl Iterator<Item = Var> + '_ {
        self.kinds
            .iter()
            .enumerate()
            .filter(|(_, kind)| **kind == NodeKind::And)
            .map(|(i, _)| Var::from_index(i))
    }

    /// Port of Gia_ManSetPhase (giaUtil.c): the value of every var under the all-zero CI
    /// assignment.
    pub fn phases(&self) -> Vec<bool> {
        let mut phase = vec![false; self.num_vars()];
        for var in self.and_vars() {
            let i = var.index();
            let (f0, f1) = (self.fanin0[i], self.fanin1[i]);
            phase[i] = (phase[f0.var().index()] ^ f0.is_complemented())
                & (phase[f1.var().index()] ^ f1.is_complemented());
        }
        phase
    }

    /// Port of Gia_ManCreateRefs (giaUtil.c): references per var from AND fanins and from COs.
    pub fn fanout_counts(&self) -> Vec<u32> {
        let mut counts = vec![0u32; self.num_vars()];
        for var in self.and_vars() {
            counts[self.fanin0[var.index()].var().index()] += 1;
            counts[self.fanin1[var.index()].var().index()] += 1;
        }
        for co in &self.cos {
            counts[co.var().index()] += 1;
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case(Var::from_index(0), false, 0)]
    #[case(Var::from_index(0), true, 1)]
    #[case(Var::from_index(5), false, 10)]
    #[case(Var::from_index(5), true, 11)]
    fn lit_encoding(#[case] var: Var, #[case] complemented: bool, #[case] raw: u32) {
        let lit = Lit::new(var, complemented);
        assert_eq!(lit.raw(), raw);
        assert_eq!(lit.var(), var);
        assert_eq!(lit.is_complemented(), complemented);
        assert_eq!((!lit).is_complemented(), !complemented);
    }

    #[test]
    fn and_vars_follow_their_fanins() {
        let mut aig = Aig::new();
        let a = aig.add_ci();
        let b = aig.add_ci();
        let n = aig.add_and(a, !b);
        aig.add_co(!n);
        aig.add_co(n);
        assert_eq!(aig.num_vars(), 4);
        assert_eq!(aig.num_ands(), 1);
        assert_eq!(
            aig.node(n.var()),
            Node::And {
                fanin0: a,
                fanin1: !b
            }
        );
        assert_eq!(aig.fanout_counts()[n.var().index()], 2);
    }

    #[test]
    #[should_panic]
    fn add_and_rejects_forward_reference() {
        let mut aig = Aig::new();
        aig.add_and(Lit::new(Var::from_index(7), false), Lit::TRUE);
    }
}
