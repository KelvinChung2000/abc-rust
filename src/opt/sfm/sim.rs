//! Random simulation of the network. Its patterns refute most resubstitutions without SAT.

use crate::opt::sfm::ntk::{Network, ObjId, Stamps};
use crate::opt::sfm::window::Window;
use rustc_hash::FxHashSet;

/// Words of 64 patterns per block, and the blocks per object. A query reads blocks until one
/// answers it.
const WORDS: usize = 8;
const BLOCKS: usize = 32;

type Block = [u64; WORDS];

/// The value of every object under random inputs.
pub struct Patterns {
    /// `BLOCKS` per object, in object order.
    values: Vec<Block>,
}

impl Patterns {
    pub fn new(ntk: &Network) -> Patterns {
        let mut patterns = Patterns {
            values: vec![[0; WORDS]; ntk.obj_count() * BLOCKS],
        };
        let mut visited = Stamps::new(ntk.obj_count());
        visited.advance();
        let mut order = Vec::new();
        for obj in (0..ntk.obj_count()).map(ObjId::from_index) {
            if ntk.is_pi(obj) {
                let values = &mut patterns.values[obj.index() * BLOCKS..][..BLOCKS];
                fill_random(values, obj);
            } else if ntk.is_node(obj) && !visited.is_current(obj) {
                post_order(ntk, Network::fanins, obj, &mut visited, &mut order);
            }
        }
        for obj in order {
            patterns.refresh(ntk, obj);
        }
        patterns
    }

    fn block(&self, obj: ObjId, block: usize) -> &Block {
        &self.values[obj.index() * BLOCKS + block]
    }

    /// Recomputes `obj` from its fanins. Returns whether its value changed.
    fn refresh(&mut self, ntk: &Network, obj: ObjId) -> bool {
        let mut changed = false;
        for b in 0..BLOCKS {
            let value = evaluate(ntk, obj, |fanin| *self.block(fanin, b));
            let slot = &mut self.values[obj.index() * BLOCKS + b];
            changed |= *slot != value;
            *slot = value;
        }
        changed
    }

    /// Recomputes the objects that `node` reaches, after its function changed. `reached` holds
    /// one stamp per object.
    pub fn update(&mut self, ntk: &Network, node: ObjId, reached: &mut Stamps) {
        reached.advance();
        let mut order = Vec::new();
        post_order(ntk, Network::fanouts, node, reached, &mut order);
        reached.advance();
        reached.mark(node);
        for obj in order.into_iter().rev() {
            if reached.is_current(obj) && self.refresh(ntk, obj) {
                for &fanout in ntk.fanouts(obj) {
                    reached.mark(fanout);
                }
            }
        }
    }
}

/// Appends the unvisited nodes that `node` reaches through `next`, each after those it reaches.
fn post_order(
    ntk: &Network,
    next: fn(&Network, ObjId) -> &[ObjId],
    node: ObjId,
    visited: &mut Stamps,
    order: &mut Vec<ObjId>,
) {
    visited.mark(node);
    for &other in next(ntk, node) {
        if ntk.is_node(other) && !visited.is_current(other) {
            post_order(ntk, next, other, visited, order);
        }
    }
    order.push(node);
}

/// Patterns that agree on every candidate fanin, split by the value the pivot must take.
struct Clash {
    onset: Block,
    offset: Block,
}

impl Clash {
    fn is_real(&self) -> bool {
        self.onset.iter().any(|&w| w != 0) && self.offset.iter().any(|&w| w != 0)
    }

    fn is_told_apart_by(&self, value: &Block) -> bool {
        let (mut equal, mut inverted) = (true, true);
        for ((&on, &off), &v) in self.onset.iter().zip(&self.offset).zip(value) {
            equal &= (on & !v) | (off & v) == 0;
            inverted &= (on & v) | (off & !v) == 0;
        }
        equal || inverted
    }

    fn halves(&self, value: &Block) -> [Clash; 2] {
        [0, u64::MAX].map(|flip| Clash {
            onset: std::array::from_fn(|w| self.onset[w] & (value[w] ^ flip)),
            offset: std::array::from_fn(|w| self.offset[w] & (value[w] ^ flip)),
        })
    }
}

/// The patterns of one window.
pub struct WindowPatterns<'a> {
    ntk: &'a Network,
    patterns: &'a Patterns,
    window: &'a Window,
    /// The TFO of the pivot, fanins first.
    tfo: Vec<ObjId>,
    /// Per block read so far, the patterns under which a root sees the pivot.
    care: Vec<Block>,
}

impl<'a> WindowPatterns<'a> {
    pub fn new(ntk: &'a Network, patterns: &'a Patterns, window: &'a Window) -> Self {
        let members: FxHashSet<ObjId> = window.tfo.iter().copied().collect();
        let tfo = window.order.iter().copied();
        WindowPatterns {
            ntk,
            patterns,
            window,
            tfo: tfo.filter(|obj| members.contains(obj)).collect(),
            care: Vec::new(),
        }
    }

    fn care(&mut self, block: usize) -> Block {
        while self.care.len() <= block {
            let next = self.observed(self.care.len());
            self.care.push(next);
        }
        self.care[block]
    }

    fn observed(&self, block: usize) -> Block {
        if self.tfo.is_empty() {
            return [u64::MAX; WORDS];
        }
        let pivot = self.window.pivot;
        let mut flipped: Vec<(ObjId, Block)> = Vec::with_capacity(self.tfo.len() + 1);
        flipped.push((pivot, self.patterns.block(pivot, block).map(|w| !w)));
        let value = |flipped: &[(ObjId, Block)], obj: ObjId| {
            let new = flipped.iter().find(|(o, _)| *o == obj);
            new.map_or(*self.patterns.block(obj, block), |(_, value)| *value)
        };
        for &obj in &self.tfo {
            let new = evaluate(self.ntk, obj, |fanin| value(&flipped, fanin));
            flipped.push((obj, new));
        }
        let mut care = [0; WORDS];
        for &root in &self.window.roots {
            let (old, new) = (self.patterns.block(root, block), value(&flipped, root));
            for (c, (a, b)) in care.iter_mut().zip(old.iter().zip(&new)) {
                *c |= a ^ b;
            }
        }
        care
    }

    /// The groups of `block` that no function of `candidates` tells apart.
    fn clashes(&mut self, candidates: &[ObjId], block: usize) -> Vec<Clash> {
        let (care, pivot) = (
            self.care(block),
            self.patterns.block(self.window.pivot, block),
        );
        let whole = Clash {
            onset: std::array::from_fn(|w| care[w] & pivot[w]),
            offset: std::array::from_fn(|w| care[w] & !pivot[w]),
        };
        let mut parts = vec![whole];
        parts.retain(Clash::is_real);
        for &candidate in candidates {
            let value = self.patterns.block(candidate, block);
            parts = parts.iter().flat_map(|part| part.halves(value)).collect();
            parts.retain(Clash::is_real);
        }
        parts
    }

    /// Whether some patterns show that the pivot is no function of `candidates`.
    pub fn refute(&mut self, candidates: &[ObjId]) -> bool {
        (0..BLOCKS).any(|b| !self.clashes(candidates, b).is_empty())
    }

    /// Keeps the sets of divisors that the patterns allow as further candidates.
    pub fn retain_allowed<const N: usize>(
        &mut self,
        candidates: &[ObjId],
        sets: &mut Vec<[ObjId; N]>,
    ) {
        for b in 0..BLOCKS {
            if sets.is_empty() {
                return;
            }
            let parts = self.clashes(candidates, b);
            sets.retain(|set| parts.iter().all(|part| self.is_resolved(part, set, b)));
        }
    }

    fn is_resolved(&self, part: &Clash, divisors: &[ObjId], block: usize) -> bool {
        match divisors {
            _ if !part.is_real() => true,
            [] => false,
            [last] => part.is_told_apart_by(self.patterns.block(*last, block)),
            [first, rest @ ..] => part
                .halves(self.patterns.block(*first, block))
                .iter()
                .all(|half| self.is_resolved(half, rest, block)),
        }
    }
}

/// A splitmix64 sequence seeded with `obj`.
fn fill_random(blocks: &mut [Block], obj: ObjId) {
    const GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut state = (obj.index() as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03);
    for word in blocks.iter_mut().flatten() {
        state = state.wrapping_add(GAMMA);
        let z = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        *word = z ^ (z >> 31);
    }
}

/// The value of `obj` from those of its fanins: a multiplexer per pair of cofactors.
fn evaluate(ntk: &Network, obj: ObjId, value: impl Fn(ObjId) -> Block) -> Block {
    let truth = ntk.truth(obj);
    let mut table: Vec<Block> = (0..1usize << ntk.fanin_count(obj))
        .map(|m| [(truth[m >> 6] >> (m & 63) & 1).wrapping_neg(); WORDS])
        .collect();
    for &fanin in ntk.fanins(obj) {
        let select = value(fanin);
        let half = table.len() / 2;
        for m in 0..half {
            let (low, high) = (table[2 * m], table[2 * m + 1]);
            table[m] = std::array::from_fn(|w| (low[w] & !select[w]) | (high[w] & select[w]));
        }
        table.truncate(half);
    }
    table[0]
}
