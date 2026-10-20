//! Sequential view of an [`Aig`] in the layout of ABC's GIA: the last `num_regs` CIs are register
//! outputs (ROs) and the last `num_regs` COs are register inputs (RIs), RO `i` paired with RI `i`.
//! Every register starts at 0. ABC establishes this when reading (`Gia_ManFlipInit1` in
//! `giaAiger.c` complements init-1 flops); X-init flops never reach ABC as flop boxes from Yosys.

use crate::aig::{Aig, Lit, Node, Var};

#[derive(Clone, Debug)]
pub struct SeqAig {
    aig: Aig,
    num_regs: usize,
}

impl SeqAig {
    /// # Panics
    /// If the AIG has fewer than `num_regs` CIs or COs.
    pub fn new(aig: Aig, num_regs: usize) -> SeqAig {
        assert!(
            num_regs <= aig.cis().len() && num_regs <= aig.cos().len(),
            "{num_regs} registers need at least as many CIs ({}) and COs ({})",
            aig.cis().len(),
            aig.cos().len()
        );
        SeqAig { aig, num_regs }
    }

    pub fn aig(&self) -> &Aig {
        &self.aig
    }

    pub fn into_aig(self) -> Aig {
        self.aig
    }

    pub fn num_regs(&self) -> usize {
        self.num_regs
    }

    pub fn num_pis(&self) -> usize {
        self.aig.cis().len() - self.num_regs
    }

    pub fn num_pos(&self) -> usize {
        self.aig.cos().len() - self.num_regs
    }

    pub fn pi(&self, i: usize) -> Var {
        assert!(i < self.num_pis(), "PI {i} out of range");
        self.aig.cis()[i]
    }

    pub fn ro(&self, i: usize) -> Var {
        assert!(i < self.num_regs, "RO {i} out of range");
        self.aig.cis()[self.num_pis() + i]
    }

    pub fn po(&self, i: usize) -> Lit {
        assert!(i < self.num_pos(), "PO {i} out of range");
        self.aig.cos()[i]
    }

    /// Driver of the next-state input of register `i`.
    pub fn ri(&self, i: usize) -> Lit {
        assert!(i < self.num_regs, "RI {i} out of range");
        self.aig.cos()[self.num_pos() + i]
    }

    pub fn pis(&self) -> &[Var] {
        &self.aig.cis()[..self.num_pis()]
    }

    pub fn ros(&self) -> &[Var] {
        &self.aig.cis()[self.num_pis()..]
    }

    pub fn pos(&self) -> &[Lit] {
        &self.aig.cos()[..self.num_pos()]
    }

    /// Register index of `var` when it is an RO.
    pub fn ro_index(&self, var: Var) -> Option<usize> {
        match self.aig.node(var) {
            Node::Ci { position } => position.checked_sub(self.num_pis()),
            _ => None,
        }
    }
}
