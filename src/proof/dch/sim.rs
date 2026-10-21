//! Random simulation that forms the initial candidate classes (dchSim.c).

use crate::aig::random::Random;
use crate::aig::{Aig, Lit, Node, Var};

use super::classes::CandidateClasses;

/// Simulation words of every var, `words` per var.
struct Simulation {
    words: usize,
    data: Vec<u32>,
}

impl Simulation {
    fn sim(&self, var: Var) -> &[u32] {
        &self.data[var.index() * self.words..(var.index() + 1) * self.words]
    }

    /// Port of Dch_PerformRandomSimulation (dchSim.c).
    fn simulate(&mut self, aig: &Aig, random: &mut Random) {
        let words = self.words;
        // ABC's constant is true with all-ones simulation; ours is false with all zeros. ANDs
        // never read it because the input has no constant fanins.
        self.data[..words].fill(0);
        for &ci in aig.cis() {
            let sim = &mut self.data[ci.index() * words..(ci.index() + 1) * words];
            for word in sim.iter_mut() {
                *word = random.next_u32();
            }
            // Bit 0 of word 0 is the all-zero pattern, so it equals the phase.
            sim[0] <<= 1;
        }
        for var in aig.and_vars() {
            let Node::And { fanin0, fanin1 } = aig.node(var) else {
                unreachable!("and_vars yields ANDs")
            };
            let mask = |lit: Lit| if lit.is_complemented() { u32::MAX } else { 0 };
            let (mask0, mask1) = (mask(fanin0), mask(fanin1));
            for k in 0..words {
                let a = self.data[fanin0.var().index() * words + k] ^ mask0;
                let b = self.data[fanin1.var().index() * words + k] ^ mask1;
                self.data[var.index() * words + k] = a & b;
            }
        }
    }

    /// Simulation normalised by phase: equal for vars equal up to complement (the basis of
    /// Dch_NodeHash and Dch_NodesAreEqual, dchSim.c).
    fn signature(&self, var: Var, phase: bool) -> Vec<u32> {
        let mask = if phase { u32::MAX } else { 0 };
        self.sim(var).iter().map(|word| word ^ mask).collect()
    }

    /// Port of Dch_NodeIsConst (dchSim.c).
    fn is_const(&self, var: Var, phase: bool) -> bool {
        let mask = if phase { u32::MAX } else { 0 };
        self.sim(var).iter().all(|word| word ^ mask == 0)
    }

    /// Port of Dch_NodesAreEqual (dchSim.c).
    fn are_equal(&self, a: Var, b: Var, phases: &[bool]) -> bool {
        let mask = if phases[a.index()] != phases[b.index()] {
            u32::MAX
        } else {
            0
        };
        self.sim(a)
            .iter()
            .zip(self.sim(b))
            .all(|(x, y)| *x == y ^ mask)
    }
}

/// Port of Dch_CreateCandEquivClasses (dchSim.c): one simulation round to form classes, then
/// seven more rounds that refine the non-constant classes only.
pub(crate) fn create_candidate_classes(
    aig: &Aig,
    phases: &[bool],
    words: usize,
    random: &mut Random,
) -> CandidateClasses {
    let mut simulation = Simulation {
        words,
        data: vec![0; aig.num_vars() * words],
    };
    simulation.simulate(aig, random);
    let candidates = (1..aig.num_vars())
        .map(Var::from_index)
        .filter(|&var| aig.is_ci(var) || aig.is_and(var));
    let mut classes = CandidateClasses::prepare(
        aig.num_vars(),
        candidates,
        |var| simulation.is_const(var, phases[var.index()]),
        |var| simulation.signature(var, phases[var.index()]),
    );
    for _ in 0..7 {
        simulation.simulate(aig, random);
        classes.refine_all(&|a, b| simulation.are_equal(a, b, phases));
    }
    classes
}
