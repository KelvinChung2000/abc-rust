//! Structurally hashed AIG under construction: the subset of ABC's `Aig_Man_t` that dch uses for
//! its intermediate networks (total AIG, fraig AIG, choice AIG). It hashes as
//! [`Strash`](crate::aig::strash::Strash) does and also keeps each node's phase and reference
//! count as nodes are created.
//!
//! Var 0 is constant false, as in [`Aig`]; ABC's `Aig_Man_t` keeps constant true at id 0. Every
//! phase-normalised expression (`lit ^ phase(lit)`) is identical under both conventions.

use rustc_hash::FxHashMap;

use crate::aig::{Aig, Lit, Var};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum StrashNode {
    Const,
    Ci,
    And { fanin0: Lit, fanin1: Lit },
}

/// Strashed AIG with reference counts and phases, ids assigned in creation order.
#[derive(Clone, Debug)]
pub(crate) struct PhasedStrash {
    nodes: Vec<StrashNode>,
    /// Value under the all-zero CI assignment (`fPhase`).
    phase: Vec<bool>,
    /// Fanout count from ANDs and COs (`nRefs`); a structural-hash hit does not count.
    refs: Vec<u32>,
    table: FxHashMap<(Lit, Lit), Var>,
    cis: Vec<Var>,
    cos: Vec<Lit>,
}

impl PhasedStrash {
    pub fn new() -> PhasedStrash {
        PhasedStrash {
            nodes: vec![StrashNode::Const],
            phase: vec![false],
            refs: vec![0],
            table: FxHashMap::default(),
            cis: Vec::new(),
            cos: Vec::new(),
        }
    }

    fn push(&mut self, node: StrashNode, phase: bool) -> Var {
        let var = Var::from_index(self.nodes.len());
        self.nodes.push(node);
        self.phase.push(phase);
        self.refs.push(0);
        var
    }

    /// Port of Aig_ObjCreateCi (aigObj.c).
    pub fn add_ci(&mut self) -> Lit {
        let var = self.push(StrashNode::Ci, false);
        self.cis.push(var);
        Lit::new(var, false)
    }

    /// Port of Aig_ObjCreateCo (aigObj.c).
    pub fn add_co(&mut self, driver: Lit) {
        self.refs[driver.var().index()] += 1;
        self.cos.push(driver);
    }

    /// Port of Aig_And (aigOper.c) with `fAddStrash` and `fCatchExor` off, as in every manager
    /// dch creates.
    pub fn and(&mut self, p0: Lit, p1: Lit) -> Lit {
        if p0 == p1 {
            return p0;
        }
        if p0 == !p1 {
            return Lit::FALSE;
        }
        if p0.var() == Var::CONST {
            return if p0 == Lit::TRUE { p1 } else { Lit::FALSE };
        }
        if p1.var() == Var::CONST {
            return if p1 == Lit::TRUE { p0 } else { Lit::FALSE };
        }
        // Aig_ObjCreateGhost orders fanins by var.
        let (fanin0, fanin1) = if p0.var() < p1.var() {
            (p0, p1)
        } else {
            (p1, p0)
        };
        if let Some(&var) = self.table.get(&(fanin0, fanin1)) {
            return Lit::new(var, false);
        }
        let phase = self.lit_phase(fanin0) & self.lit_phase(fanin1);
        let var = self.push(StrashNode::And { fanin0, fanin1 }, phase);
        self.refs[fanin0.var().index()] += 1;
        self.refs[fanin1.var().index()] += 1;
        self.table.insert((fanin0, fanin1), var);
        Lit::new(var, false)
    }

    pub fn fanins(&self, var: Var) -> Option<(Lit, Lit)> {
        match self.nodes[var.index()] {
            StrashNode::And { fanin0, fanin1 } => Some((fanin0, fanin1)),
            StrashNode::Const | StrashNode::Ci => None,
        }
    }

    pub fn is_and(&self, var: Var) -> bool {
        matches!(self.nodes[var.index()], StrashNode::And { .. })
    }

    pub fn is_ci(&self, var: Var) -> bool {
        self.nodes[var.index()] == StrashNode::Ci
    }

    pub fn phase(&self, var: Var) -> bool {
        self.phase[var.index()]
    }

    /// `Aig_ObjPhaseReal`: phase of the var, complemented with the literal.
    pub fn lit_phase(&self, lit: Lit) -> bool {
        self.phase(lit.var()) ^ lit.is_complemented()
    }

    pub fn refs(&self, var: Var) -> u32 {
        self.refs[var.index()]
    }

    pub fn num_vars(&self) -> usize {
        self.nodes.len()
    }

    pub fn cis(&self) -> &[Var] {
        &self.cis
    }

    pub fn cos(&self) -> &[Lit] {
        &self.cos
    }

    /// Port of Aig_ObjIsMuxType (aigUtil.c).
    pub fn is_mux_type(&self, var: Var) -> bool {
        let Some((c0, c1)) = self.fanins(var) else {
            return false;
        };
        if !c0.is_complemented() || !c1.is_complemented() {
            return false;
        }
        let (Some((a0, a1)), Some((b0, b1))) = (self.fanins(c0.var()), self.fanins(c1.var()))
        else {
            return false;
        };
        let opposite =
            |x: Lit, y: Lit| x.var() == y.var() && x.is_complemented() != y.is_complemented();
        opposite(a0, b0) || opposite(a0, b1) || opposite(a1, b0) || opposite(a1, b1)
    }

    /// Port of Aig_ObjRecognizeMux (aigUtil.c). Returns `(control, then, else)`; the control is
    /// always a positive literal.
    pub fn recognize_mux(&self, var: Var) -> (Lit, Lit, Lit) {
        assert!(
            self.is_mux_type(var),
            "recognize_mux on non-MUX node {var:?}"
        );
        let (c0, c1) = self.fanins(var).expect("MUX is an AND");
        let (a0, a1) = self.fanins(c0.var()).expect("MUX child is an AND");
        let (b0, b1) = self.fanins(c1.var()).expect("MUX child is an AND");
        let opposite =
            |x: Lit, y: Lit| x.var() == y.var() && x.is_complemented() != y.is_complemented();
        if opposite(a1, b1) {
            if a1.is_complemented() {
                (b1, !b0, !a0)
            } else {
                (a1, !a0, !b0)
            }
        } else if opposite(a0, b0) {
            if a0.is_complemented() {
                (b0, !b1, !a1)
            } else {
                (a0, !a1, !b1)
            }
        } else if opposite(a0, b1) {
            if a0.is_complemented() {
                (b1, !b0, !a1)
            } else {
                (a0, !a1, !b0)
            }
        } else if opposite(a1, b0) {
            if a1.is_complemented() {
                (b0, !b1, !a0)
            } else {
                (a1, !a0, !b1)
            }
        } else {
            unreachable!("is_mux_type accepted a node without a MUX pattern")
        }
    }

    /// Copy into an immutable [`Aig`] with the same var ids, fanin order and CO order.
    pub fn to_aig(&self) -> Aig {
        let mut aig = Aig::new();
        for node in &self.nodes[1..] {
            match *node {
                StrashNode::Const => unreachable!("only var 0 is the constant"),
                StrashNode::Ci => {
                    aig.add_ci();
                }
                StrashNode::And { fanin0, fanin1 } => {
                    aig.add_and(fanin0, fanin1);
                }
            }
        }
        for &co in &self.cos {
            aig.add_co(co);
        }
        aig
    }
}
