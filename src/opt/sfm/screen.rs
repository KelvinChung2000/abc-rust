//! Random simulation of one window, to skip SAT calls on fanins that cannot be removed.

use crate::aig::random::Random;
use crate::opt::sfm::ntk::{Network, ObjId};
use crate::opt::sfm::window::Window;

const WORDS: usize = 16;

/// One value per simulation pattern.
type Patterns = [u64; WORDS];

/// Input patterns of a network and the per-object values of the last simulated window.
pub struct RemovalScreen {
    inputs: Vec<Patterns>,
    values: Vec<Patterns>,
    /// Values with the pivot complemented; equal to `values` outside the pivot's TFO.
    flipped: Vec<Patterns>,
}

/// The observable patterns of a pivot, split by the pivot's value.
pub struct CareSet<'a> {
    screen: &'a RemovalScreen,
    onset: Patterns,
    offset: Patterns,
}

impl RemovalScreen {
    pub fn new(ntk: &Network) -> RemovalScreen {
        let mut random = Random::reset();
        let mut word = || (u64::from(random.next_u32()) << 32) | u64::from(random.next_u32());
        let inputs = (0..ntk.obj_count())
            .take_while(|&i| ntk.is_pi(ObjId::from_index(i)))
            .map(|_| std::array::from_fn(|_| word()))
            .collect();
        RemovalScreen {
            inputs,
            values: vec![[0; WORDS]; ntk.obj_count()],
            flipped: vec![[0; WORDS]; ntk.obj_count()],
        }
    }

    pub fn simulate(&mut self, ntk: &Network, window: &Window) -> CareSet<'_> {
        for &obj in &window.order {
            let i = obj.index();
            if ntk.is_pi(obj) {
                self.values[i] = self.inputs[i];
                self.flipped[i] = self.inputs[i];
                continue;
            }
            self.values[i] = evaluate(ntk, obj, &self.values);
            self.flipped[i] = if obj == window.pivot {
                self.values[i].map(|w| !w)
            } else if ntk.fanins(obj).iter().any(|f| self.differs(*f)) {
                evaluate(ntk, obj, &self.flipped)
            } else {
                self.values[i]
            };
        }
        let mut observable = [if window.roots.is_empty() { u64::MAX } else { 0 }; WORDS];
        for root in &window.roots {
            let (old, new) = (self.values[root.index()], self.flipped[root.index()]);
            for (o, (a, b)) in observable.iter_mut().zip(old.iter().zip(&new)) {
                *o |= a ^ b;
            }
        }
        let pivot = self.values[window.pivot.index()];
        CareSet {
            onset: std::array::from_fn(|w| observable[w] & pivot[w]),
            offset: std::array::from_fn(|w| observable[w] & !pivot[w]),
            screen: self,
        }
    }

    fn differs(&self, obj: ObjId) -> bool {
        self.values[obj.index()] != self.flipped[obj.index()]
    }
}

impl CareSet<'_> {
    /// Whether two simulated patterns prove that the pivot is not a function of `fanins`.
    /// `false` proves nothing.
    pub fn refutes(&self, fanins: &[ObjId]) -> bool {
        self.overlap(self.onset, self.offset, fanins)
    }

    fn overlap(&self, onset: Patterns, offset: Patterns, fanins: &[ObjId]) -> bool {
        if onset == [0; WORDS] || offset == [0; WORDS] {
            return false;
        }
        let Some((fanin, rest)) = fanins.split_first() else {
            return true;
        };
        let value = &self.screen.values[fanin.index()];
        let where_one = |p: &Patterns| std::array::from_fn(|w| p[w] & value[w]);
        let where_zero = |p: &Patterns| std::array::from_fn(|w| p[w] & !value[w]);
        self.overlap(where_one(&onset), where_one(&offset), rest)
            || self.overlap(where_zero(&onset), where_zero(&offset), rest)
    }
}

fn evaluate(ntk: &Network, obj: ObjId, values: &[Patterns]) -> Patterns {
    let truth = ntk.truth(obj);
    let fanins = ntk.fanins(obj);
    let mut cofactors: Vec<Patterns> = (0..1usize << fanins.len())
        .map(|m| [0u64.wrapping_sub((truth[m / 64] >> (m % 64)) & 1); WORDS])
        .collect();
    for fanin in fanins {
        let select = &values[fanin.index()];
        for m in 0..cofactors.len() / 2 {
            let (low, high) = (cofactors[2 * m], cofactors[2 * m + 1]);
            cofactors[m] = std::array::from_fn(|w| low[w] ^ ((low[w] ^ high[w]) & select[w]));
        }
        cofactors.truncate(cofactors.len() / 2);
    }
    cofactors[0]
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::opt::sfm::ntk::ObjSpec;
    use crate::opt::sfm::solve::{Interpolant, WindowSolver};
    use crate::opt::sfm::window::{WindowBuilder, WindowLimits};
    use crate::sat::BatSat;

    const INPUTS: usize = 6;
    const NODES: usize = 40;

    /// Three-input nodes over 6 PIs, few enough minterms for the patterns to cover them all.
    fn random_network(seed: u32) -> Network {
        let mut random = Random::reset();
        for _ in 0..seed {
            random.next_u32();
        }
        let mut below = |n: usize| random.next_u32() as usize % n;
        let mut objs = vec![
            ObjSpec {
                fanins: Vec::new(),
                fixed: false,
                empty: false,
                truth: vec![0],
            };
            INPUTS
        ];
        for _ in 0..NODES {
            let mut fanins = Vec::new();
            while fanins.len() < 3 {
                let fanin = ObjId::from_index(below(objs.len()));
                if !fanins.contains(&fanin) {
                    fanins.push(fanin);
                }
            }
            let byte = 1 + below(254) as u64;
            objs.push(ObjSpec {
                fanins,
                fixed: false,
                empty: false,
                truth: vec![byte * 0x0101_0101_0101_0101],
            });
        }
        let undriven: Vec<ObjId> = (INPUTS..objs.len())
            .map(ObjId::from_index)
            .filter(|id| !objs.iter().any(|o| o.fanins.contains(id)))
            .collect();
        let outputs = undriven.len();
        objs.extend(undriven.into_iter().map(|driver| ObjSpec {
            fanins: vec![driver],
            fixed: false,
            empty: false,
            truth: vec![0xAAAA_AAAA_AAAA_AAAA],
        }));
        Network::new(objs, INPUTS, outputs)
    }

    #[rstest]
    fn refutes_exactly_the_removals_sat_finds_infeasible(#[values(0, 1, 2, 3, 4, 5)] seed: u32) {
        let ntk = random_network(seed);
        let limits = WindowLimits {
            tfo_levels: 5,
            fanout_max: 30,
            window_size_max: None,
            level_max: ntk.max_level(),
        };
        let mut builder = WindowBuilder::new(ntk.obj_count());
        let mut screen = RemovalScreen::new(&ntk);
        let mut verdicts = [0; 2];
        for node in ntk.nodes() {
            let window = builder.create(&ntk, node, &limits).expect("no size limit");
            let care = screen.simulate(&ntk, &window);
            for f in 0..ntk.fanin_count(node) {
                let mut others = ntk.fanins(node).to_vec();
                others.remove(f);
                let refuted = care.refutes(&others);
                let infeasible = WindowSolver::new(&ntk, &window, BatSat::default(), None)
                    .is_some_and(|mut solver| {
                        let candidates: Vec<_> = others.iter().map(|&o| solver.var(o)).collect();
                        solver.interpolant(&candidates) == Interpolant::Infeasible
                    });
                assert_eq!(refuted, infeasible, "fanin {f} of {node:?}");
                verdicts[usize::from(refuted)] += 1;
            }
        }
        assert!(verdicts.iter().all(|&n| n > 0), "{verdicts:?}");
    }
}
