//! Sequential bit-parallel simulation that refines candidate equivalence classes (ABC's
//! `Cec_ManSim_t`, `cecClass.c`, `cecSeq.c`, `cecMan.c`).
//!
//! ABC recycles per-node simulation memory by reference counting and refines a class when its
//! last member has been simulated. Here every node keeps its words for the whole round and the
//! classes are refined after the sweep, which yields the same classes: a class is only refined
//! once all its members are simulated, and the split of a class depends only on its members.

use rustc_hash::FxHashMap;

use crate::aig::equiv::{EquivClasses, Repr};
use crate::aig::random::Random;
use crate::aig::seq::SeqAig;
use crate::aig::{Node, Var};

/// Rows of `stride` 32-bit simulation words (ABC's `Vec_PtrAllocSimInfo`).
#[derive(Clone, Debug)]
pub struct SimMatrix {
    stride: usize,
    data: Vec<u32>,
}

impl SimMatrix {
    /// `rows` rows of `stride` zero words.
    pub fn zeroed(rows: usize, stride: usize) -> SimMatrix {
        SimMatrix {
            stride,
            data: vec![0; rows * stride],
        }
    }

    pub fn num_rows(&self) -> usize {
        self.data.len() / self.stride
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn row(&self, i: usize) -> &[u32] {
        &self.data[i * self.stride..(i + 1) * self.stride]
    }

    pub fn row_mut(&mut self, i: usize) -> &mut [u32] {
        &mut self.data[i * self.stride..(i + 1) * self.stride]
    }

    pub fn bit(&self, row: usize, bit: usize) -> bool {
        (self.row(row)[bit / 32] >> (bit % 32)) & 1 == 1
    }

    pub fn set_bit(&mut self, row: usize, bit: usize, value: bool) {
        let word = &mut self.row_mut(row)[bit / 32];
        let mask = 1u32 << (bit % 32);
        if value {
            *word |= mask;
        } else {
            *word &= !mask;
        }
    }
}

/// Port of Cec_ManSimCompareConst (cecClass.c): constant up to the phase of pattern 0.
fn sim_is_const(sim: &[u32]) -> bool {
    if sim[0] & 1 == 1 {
        sim.iter().all(|&w| w == !0)
    } else {
        sim.iter().all(|&w| w == 0)
    }
}

/// Port of Cec_ManSimCompareEqual (cecClass.c): equal up to complementation.
fn sim_is_equal(a: &[u32], b: &[u32]) -> bool {
    if (a[0] & 1) == (b[0] & 1) {
        a == b
    } else {
        a.iter().zip(b).all(|(&x, &y)| x == !y)
    }
}

/// Sequential simulator over one [`SeqAig`] (ABC's `Cec_ManSim_t` with `fSeqSimulate = 1`).
pub struct SeqSimulator<'a> {
    seq: &'a SeqAig,
    /// Words simulated per node in the current round (`p->nWords`).
    words: usize,
    /// Per-CI input words of the round (`vCiSimInfo`), `max_words` wide.
    ci_info: SimMatrix,
    /// Per-CO output words of the last round (`vCoSimInfo`); the RI rows carry the state.
    co_info: SimMatrix,
    /// Fanout count per var (`Gia_ManCreateValueRefs`).
    refs: Vec<u32>,
    /// Node words of the current round, `words` wide.
    node_sims: SimMatrix,
}

impl<'a> SeqSimulator<'a> {
    /// Port of Cec_ManSimStart (cecMan.c) for a sequential AIG.
    pub fn new(seq: &'a SeqAig, max_words: usize) -> SeqSimulator<'a> {
        assert!(max_words > 0, "simulation needs at least one word");
        let aig = seq.aig();
        SeqSimulator {
            seq,
            words: max_words,
            ci_info: SimMatrix::zeroed(aig.cis().len(), max_words),
            co_info: SimMatrix::zeroed(aig.cos().len(), max_words),
            refs: aig.fanout_counts(),
            node_sims: SimMatrix::zeroed(aig.num_vars(), max_words),
        }
    }

    fn max_words(&self) -> usize {
        self.ci_info.stride()
    }

    /// Port of Cec_ManSimClassesPrepare (cecClass.c) with `LevelMax = -1`, no latch-only
    /// correspondence, sequential simulation and no preloaded patterns: every AND and every
    /// referenced RO starts as a constant candidate, then simulation runs four rounds at each of
    /// 1, 3, 7, 15, ... words up to the maximum.
    pub fn prepare_classes(&mut self, rng: &mut Random) -> EquivClasses {
        let aig = self.seq.aig();
        let mut classes = EquivClasses::new(aig.num_vars());
        for var in aig.and_vars() {
            classes.set_repr(var, Repr::Const);
        }
        for &ro in self.seq.ros() {
            if self.refs[ro.index()] > 0 {
                classes.set_repr(ro, Repr::Const);
            }
        }
        self.words = 1;
        while self.words <= self.max_words() {
            for _ in 0..4 {
                self.create_info(rng);
                self.simulate_round(&mut classes);
            }
            self.words = 2 * self.words + 1;
        }
        classes
    }

    /// Port of Cec_ManSimClassesRefine (cecClass.c): `rounds` rounds at full width.
    pub fn refine_classes(&mut self, classes: &mut EquivClasses, rounds: usize, rng: &mut Random) {
        self.words = self.max_words();
        for _ in 0..rounds {
            self.create_info(rng);
            self.simulate_round(classes);
        }
    }

    /// Port of Cec_ManSimCreateInfo (cecClass.c), sequential branch: random PI words, the RO
    /// words copied from the RI words of the previous round.
    fn create_info(&mut self, rng: &mut Random) {
        let num_pis = self.seq.num_pis();
        let num_pos = self.seq.num_pos();
        for i in 0..num_pis {
            for w in 0..self.words {
                self.ci_info.row_mut(i)[w] = rng.next_u32();
            }
        }
        for i in 0..self.seq.num_regs() {
            for w in 0..self.words {
                self.ci_info.row_mut(num_pis + i)[w] = self.co_info.row(num_pos + i)[w];
            }
        }
    }

    /// Port of Cec_ManSeqResimulate (cecSeq.c): `info` holds the register rows followed by the PI
    /// rows of each of `frames` frames, `max_words` wide.
    pub fn resimulate(&mut self, info: &SimMatrix, frames: usize, classes: &mut EquivClasses) {
        let num_regs = self.seq.num_regs();
        let num_pis = self.seq.num_pis();
        let num_pos = self.seq.num_pos();
        assert_eq!(info.stride(), self.max_words(), "resimulation info width");
        assert_eq!(
            info.num_rows(),
            num_regs + num_pis * frames,
            "resimulation info must hold the registers and {frames} frames of PIs"
        );
        self.words = self.max_words();
        for k in 0..num_regs {
            let words = info.row(k).to_vec();
            self.co_info.row_mut(num_pos + k)[..self.words].copy_from_slice(&words[..self.words]);
        }
        let mut row = num_regs;
        for _ in 0..frames {
            for i in 0..num_pis {
                let words = info.row(row).to_vec();
                self.ci_info.row_mut(i)[..self.words].copy_from_slice(&words[..self.words]);
                row += 1;
            }
            for i in 0..num_regs {
                let words = self.co_info.row(num_pos + i)[..self.words].to_vec();
                self.ci_info.row_mut(num_pis + i)[..self.words].copy_from_slice(&words);
            }
            self.simulate_round(classes);
        }
    }

    /// Port of Cec_ManSimSimulateRound (cecClass.c) without a miter check or pattern scoring.
    fn simulate_round(&mut self, classes: &mut EquivClasses) {
        let aig = self.seq.aig();
        let words = self.words;
        let stride = self.node_sims.stride();
        let mut refined_consts: Vec<Var> = Vec::new();
        self.node_sims.row_mut(0)[..words].fill(0);
        for i in 1..aig.num_vars() {
            let var = Var::from_index(i);
            match aig.node(var) {
                Node::Const => unreachable!("only var 0 is the constant"),
                Node::Ci { position } => {
                    let src = &self.ci_info.row(position)[..words];
                    let dst = &mut self.node_sims.data[i * stride..i * stride + words];
                    dst.copy_from_slice(src);
                    // The first pattern is always the all-zero input.
                    dst[0] &= !1;
                }
                Node::And { fanin0, fanin1 } => {
                    let (i0, i1) = (fanin0.var().index(), fanin1.var().index());
                    let (c0, c1) = (fanin0.is_complemented(), fanin1.is_complemented());
                    for w in 0..words {
                        let a = self.node_sims.data[i0 * stride + w];
                        let b = self.node_sims.data[i1 * stride + w];
                        let a = if c0 { !a } else { a };
                        let b = if c1 { !b } else { b };
                        self.node_sims.data[i * stride + w] = a & b;
                    }
                }
            }
            if classes.is_const(var) && !sim_is_const(&self.node_sims.row(i)[..words]) {
                refined_consts.push(var);
            }
            if classes.is_tail(var) {
                let Repr::Node(head) = classes.repr(var) else {
                    unreachable!("a tail has a class head")
                };
                self.refine_class(classes, head);
            }
        }
        for (co, &driver) in aig.cos().iter().enumerate() {
            let src = driver.var().index() * stride;
            for w in 0..words {
                let value = self.node_sims.data[src + w];
                self.co_info.row_mut(co)[w] = if driver.is_complemented() {
                    !value
                } else {
                    value
                };
            }
        }
        self.process_refined(classes, &refined_consts);
    }

    fn sim(&self, var: Var) -> &[u32] {
        &self.node_sims.row(var.index())[..self.words]
    }

    /// Port of Cec_ManSimClassRefineOne (cecClass.c): splits the class of `head` until every
    /// class has equal simulation words.
    fn refine_class(&self, classes: &mut EquivClasses, head: Var) {
        let mut head = head;
        loop {
            let members = classes.class_members(head);
            let (same, other): (Vec<Var>, Vec<Var>) = members
                .iter()
                .partition(|&&m| m == head || sim_is_equal(self.sim(head), self.sim(m)));
            if other.is_empty() {
                return;
            }
            classes.create_class(&same);
            classes.create_class(&other);
            if other.len() < 2 {
                return;
            }
            head = other[0];
        }
    }

    /// Port of Cec_ManSimProcessRefined (cecClass.c): the constant candidates that failed this
    /// round form new classes among themselves, grouped by their simulation words.
    fn process_refined(&self, classes: &mut EquivClasses, refined: &[Var]) {
        let mut groups: FxHashMap<Vec<u32>, Vec<Var>> = FxHashMap::default();
        let mut order: Vec<Vec<u32>> = Vec::new();
        for &var in refined {
            let sim = self.sim(var);
            let key: Vec<u32> = if sim[0] & 1 == 1 {
                sim.iter().map(|&w| !w).collect()
            } else {
                sim.to_vec()
            };
            groups
                .entry(key.clone())
                .or_insert_with(|| {
                    order.push(key);
                    Vec::new()
                })
                .push(var);
        }
        for key in &order {
            let members = &groups[key];
            classes.create_class(members);
        }
    }
}
