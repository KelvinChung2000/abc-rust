//! Speculatively reduced miters (SRMs) for signal correspondence (`cecCorr.c`).
//!
//! Each CO of an SRM asserts that one candidate pair differs; the pair is recorded in
//! [`Srm::pairs`] at the CO's position.

use crate::aig::dup::cleanup;
use crate::aig::equiv::EquivClasses;
use crate::aig::seq::SeqAig;
use crate::aig::strash::Strash;
use crate::aig::{Aig, Lit, Node, Var};

/// One candidate pair checked by an SRM CO (`vOutputs`). `repr` is `Var::CONST` for a constant
/// candidate.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct CandidatePair {
    pub repr: Var,
    pub member: Var,
}

/// A combinational SRM and the pair behind each of its COs.
pub struct Srm {
    pub miter: Aig,
    pub pairs: Vec<CandidatePair>,
}

/// Copies of the sequential AIG's vars in each time frame of the SRM (`vCopies`).
struct Unroller<'a> {
    seq: &'a SeqAig,
    classes: &'a EquivClasses,
    phases: Vec<bool>,
    copies: Vec<Option<Lit>>,
    num_vars: usize,
    new: Strash,
}

impl<'a> Unroller<'a> {
    fn new(seq: &'a SeqAig, classes: &'a EquivClasses, frames: usize) -> Self {
        let num_vars = seq.aig().num_vars();
        Unroller {
            seq,
            classes,
            phases: seq.aig().phases(),
            copies: vec![None; frames * num_vars],
            num_vars,
            new: Strash::new(),
        }
    }

    fn copy(&self, frame: usize, var: Var) -> Option<Lit> {
        self.copies[frame * self.num_vars + var.index()]
    }

    fn set_copy(&mut self, frame: usize, var: Var, lit: Lit) {
        self.copies[frame * self.num_vars + var.index()] = Some(lit);
    }

    fn phase(&self, var: Var) -> bool {
        self.phases[var.index()]
    }

    /// Copy of fanin literal `lit` in `frame`, which must exist.
    fn fanin_copy(&self, frame: usize, lit: Lit) -> Lit {
        let base = self
            .copy(frame, lit.var())
            .unwrap_or_else(|| panic!("{:?} has no copy in frame {frame}", lit.var()));
        base.not_cond(lit.is_complemented())
    }

    /// Port of Gia_ManCorrSpecReal (cecCorr.c): the value of `var` in `frame` computed from its
    /// fanins, not replaced by its representative.
    fn real(&mut self, frame: usize, var: Var) -> Lit {
        let aig = self.seq.aig();
        match aig.node(var) {
            Node::And { fanin0, fanin1 } => {
                self.reduce_rec(frame, fanin0.var());
                self.reduce_rec(frame, fanin1.var());
                let a = self.fanin_copy(frame, fanin0);
                let b = self.fanin_copy(frame, fanin1);
                self.new.and(a, b)
            }
            Node::Ci { .. } => {
                let reg = self
                    .seq
                    .ro_index(var)
                    .unwrap_or_else(|| panic!("{var:?} is a PI without a copy in frame {frame}"));
                if frame == 0 {
                    return self
                        .copy(0, var)
                        .unwrap_or_else(|| panic!("RO {var:?} has no frame-0 copy"));
                }
                let ri = self.seq.ri(reg);
                self.reduce_rec(frame - 1, ri.var());
                self.fanin_copy(frame - 1, ri)
            }
            Node::Const => unreachable!("the constant always has a copy"),
        }
    }

    /// Port of Gia_ManCorrSpecReduce_rec (cecCorr.c).
    fn reduce_rec(&mut self, frame: usize, var: Var) {
        if self.copy(frame, var).is_some() {
            return;
        }
        if let Some(repr) = self.classes.representative(var) {
            self.reduce_rec(frame, repr);
            let lit = self
                .copy(frame, repr)
                .expect("the representative was just reduced")
                .not_cond(self.phase(repr) ^ self.phase(var));
            self.set_copy(frame, var, lit);
            return;
        }
        let lit = self.real(frame, var);
        self.set_copy(frame, var, lit);
    }

    /// Appends the PIs of `frames` frames as CIs and sets the constant's copy in each frame.
    fn add_frame_pis(&mut self, frames: usize) {
        for frame in 0..frames {
            self.set_copy(frame, Var::CONST, Lit::FALSE);
            for i in 0..self.seq.num_pis() {
                let ci = self.new.add_ci();
                self.set_copy(frame, self.seq.pi(i), ci);
            }
        }
    }

    fn finish(self, outputs: Vec<Lit>, pairs: Vec<CandidatePair>) -> Srm {
        let mut new = self.new;
        for lit in outputs {
            new.add_co(lit);
        }
        Srm {
            miter: cleanup(&new.into_aig()).0,
            pairs,
        }
    }
}

/// Port of Gia_ManCorrSpecReduce (cecCorr.c) for the inductive step with `fScorr = 1` and
/// implication rings (`fRings = 1`): frame 0 starts from a free state in which equivalent ROs
/// share one CI, and frame `frames` checks each class as a ring of implications.
pub fn spec_reduce_rings(seq: &SeqAig, classes: &EquivClasses, frames: usize) -> Srm {
    assert!(frames > 0, "the inductive step needs at least one frame");
    assert!(seq.num_regs() > 0, "speculative reduction needs registers");
    let mut u = Unroller::new(seq, classes, frames + 1);
    u.set_copy(0, Var::CONST, Lit::FALSE);
    for &ro in seq.ros() {
        let ci = u.new.add_ci();
        u.set_copy(0, ro, ci);
    }
    for &ro in seq.ros() {
        if let Some(repr) = classes.representative(ro) {
            let lit = u
                .copy(0, repr)
                .expect("an RO's representative is an RO or the constant");
            u.set_copy(0, ro, lit);
        }
    }
    u.add_frame_pis(frames + 1);
    let mut outputs = Vec::new();
    let mut pairs = Vec::new();
    for i in 1..seq.aig().num_vars() {
        let head = Var::from_index(i);
        if classes.is_const(head) {
            let lit = u.real(frames, head).not_cond(u.phase(head));
            if lit != Lit::FALSE {
                pairs.push(CandidatePair {
                    repr: Var::CONST,
                    member: head,
                });
                outputs.push(lit);
            }
        } else if classes.is_head(head) {
            let members = classes.class_members(head);
            // Each member implies the next one, and the last implies the head.
            let links = members
                .windows(2)
                .map(|w| (w[0], w[1]))
                .chain(std::iter::once((members[members.len() - 1], head)));
            for (prev, obj) in links {
                let prev_new = u.real(frames, prev);
                let obj_new = u.real(frames, obj);
                let prev_new = prev_new.not_cond(u.phase(head) ^ u.phase(prev));
                let obj_new = obj_new.not_cond(u.phase(head) ^ u.phase(obj));
                if prev_new != obj_new && prev_new != Lit::FALSE && obj_new != Lit::TRUE {
                    pairs.push(CandidatePair {
                        repr: prev,
                        member: obj,
                    });
                    outputs.push(u.new.and(prev_new, !obj_new));
                }
            }
        }
    }
    u.finish(outputs, pairs)
}

/// Port of Gia_ManCorrSpecReduceInit (cecCorr.c) for the base case with `fScorr = 1` and no
/// prefix (`nPrefix = 0`): frames start from the all-zero state, and frames `0..frames` check
/// every candidate against its representative with an XOR. ABC ignores `fRings` here.
pub fn spec_reduce_init(seq: &SeqAig, classes: &EquivClasses, frames: usize) -> Srm {
    assert!(frames > 0, "the base case needs a frame");
    assert!(seq.num_regs() > 0, "speculative reduction needs registers");
    let mut u = Unroller::new(seq, classes, frames + 1);
    for &ro in seq.ros() {
        u.new.add_ci();
        u.set_copy(0, ro, Lit::FALSE);
    }
    u.add_frame_pis(frames + 1);
    let mut outputs = Vec::new();
    let mut pairs = Vec::new();
    for frame in 0..frames {
        for i in 1..seq.aig().num_vars() {
            let var = Var::from_index(i);
            let Some(repr) = classes.representative(var) else {
                continue;
            };
            let prev_new = if classes.is_const(var) {
                Lit::FALSE
            } else {
                u.real(frame, repr)
            };
            let obj_new = u.real(frame, var);
            let obj_new = obj_new.not_cond(u.phase(repr) ^ u.phase(var));
            if prev_new != obj_new {
                pairs.push(CandidatePair { repr, member: var });
                outputs.push(u.new.xor(prev_new, obj_new));
            }
        }
    }
    u.finish(outputs, pairs)
}
