//! Which LUTs of a mapping share dual-output cells.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use rustc_hash::FxHashMap;

use crate::aig::Var;
use crate::io::PairRule;
use crate::map::mapping::LutMapping;

/// Partners looked up per LUT among the later readers of one leaf.
const READERS_SCANNED: usize = 256;

/// LUTs that pair with few others are matched first, each to its scarcest partner.
type Scarcity = (usize, Reverse<usize>, usize);

/// The unmatched LUTs. Two LUTs whose leaf counts add up to at most `max_union` always pair,
/// so only pairs that depend on shared leaves are stored.
struct FreeLuts {
    rule: PairRule,
    leaves: Vec<usize>,
    sharing: Vec<Vec<usize>>,
    /// Per leaf count, `(free LUTs in sharing[lut], lut)` of the free LUTs.
    by_leaves: Vec<BTreeSet<(usize, usize)>>,
    free_sharing: Vec<usize>,
}

impl FreeLuts {
    fn new(leaves: Vec<usize>, sharing: Vec<Vec<usize>>, rule: PairRule) -> FreeLuts {
        let free_sharing: Vec<usize> = sharing.iter().map(Vec::len).collect();
        let mut by_leaves = vec![BTreeSet::new(); rule.max_leaves + 1];
        for (lut, (&size, &partners)) in leaves.iter().zip(&free_sharing).enumerate() {
            by_leaves[size].insert((partners, lut));
        }
        FreeLuts {
            rule,
            leaves,
            sharing,
            by_leaves,
            free_sharing,
        }
    }

    fn sizes_that_always_fit(&self, size: usize) -> std::ops::RangeInclusive<usize> {
        0..=self
            .rule
            .max_leaves
            .min(self.rule.max_union.saturating_sub(size))
    }

    fn scarcity(&self, lut: usize) -> Scarcity {
        let size = self.leaves[lut];
        let sizes = self.sizes_that_always_fit(size);
        let itself = usize::from(sizes.contains(&size));
        let any: usize = sizes.map(|s| self.by_leaves[s].len()).sum();
        (self.free_sharing[lut] + any - itself, Reverse(size), lut)
    }

    fn scarcest_of(&self, sizes: impl Iterator<Item = usize>) -> Option<Scarcity> {
        let mut best: Option<Scarcity> = None;
        for size in sizes {
            if let Some(&(_, lut)) = self.by_leaves[size].first() {
                let scarcity = self.scarcity(lut);
                best = Some(best.map_or(scarcity, |b| b.min(scarcity)));
            }
        }
        best
    }

    fn take(&mut self, lut: usize) {
        let removed = self.by_leaves[self.leaves[lut]].remove(&(self.free_sharing[lut], lut));
        assert!(removed, "LUT {lut} is matched twice");
        for i in 0..self.sharing[lut].len() {
            let other = self.sharing[lut][i];
            let class = &mut self.by_leaves[self.leaves[other]];
            if class.remove(&(self.free_sharing[other], other)) {
                self.free_sharing[other] -= 1;
                class.insert((self.free_sharing[other], other));
            }
        }
    }

    fn is_free(&self, lut: usize) -> bool {
        self.by_leaves[self.leaves[lut]].contains(&(self.free_sharing[lut], lut))
    }

    fn next_pair(&mut self) -> Option<(usize, usize)> {
        loop {
            let (_, _, lut) = self.scarcest_of(0..self.by_leaves.len())?;
            self.take(lut);
            let sharing = self.sharing[lut]
                .iter()
                .filter(|&&other| self.is_free(other))
                .map(|&other| self.scarcity(other))
                .min();
            let any = self.scarcest_of(self.sizes_that_always_fit(self.leaves[lut]));
            if let Some((_, _, partner)) = sharing.into_iter().chain(any).min() {
                self.take(partner);
                return Some((lut, partner));
            }
        }
    }
}

impl LutMapping {
    /// Index pairs into `luts` that share one cell under `rule`, each LUT in at most one pair.
    /// A greedy maximal matching, so a placer can always realise it.
    pub fn pairs(&self, rule: PairRule) -> Vec<(usize, usize)> {
        let small: Vec<usize> = (0..self.luts.len())
            .filter(|&i| self.luts[i].leaves.len() <= rule.max_leaves)
            .collect();
        let leaves_of = |s: usize| self.luts[small[s]].leaves.as_slice();
        let mut readers: FxHashMap<Var, Vec<usize>> = FxHashMap::default();
        for s in 0..small.len() {
            for &leaf in leaves_of(s) {
                readers.entry(leaf).or_default().push(s);
            }
        }
        let mut sharing = vec![Vec::new(); small.len()];
        for readers in readers.values() {
            for (i, &a) in readers.iter().enumerate() {
                for &b in readers[i + 1..].iter().take(READERS_SCANNED) {
                    let (la, lb) = (leaves_of(a), leaves_of(b));
                    let shared = la.iter().filter(|l| lb.contains(l)).count();
                    let total = la.len() + lb.len();
                    if total > rule.max_union && total - shared <= rule.max_union {
                        sharing[a].push(b);
                        sharing[b].push(a);
                    }
                }
            }
        }
        for partners in &mut sharing {
            partners.sort_unstable();
            partners.dedup();
        }
        let sizes = (0..small.len()).map(|s| leaves_of(s).len()).collect();
        let mut free = FreeLuts::new(sizes, sharing, rule);
        std::iter::from_fn(|| free.next_pair())
            .map(|(a, b)| (small[a], small[b]))
            .collect()
    }
}
