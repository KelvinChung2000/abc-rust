//! Cuts of the `&if` mapper (`If_Cut_t` leaves and signature, map/if/if.h).

use crate::aig::Var;

pub const MAX_CUT_SIZE: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cut {
    leaves: [Var; MAX_CUT_SIZE],
    len: u8,
    /// OR of `1 << (leaf % 31)` (`If_ObjCutSign`); a necessary condition for subset and size tests.
    signature: u32,
}

fn bit(var: Var) -> u32 {
    1u32 << (var.index() % 31)
}

impl Cut {
    /// The cut of a constant: no leaves.
    pub fn empty() -> Cut {
        Cut {
            leaves: [Var::CONST; MAX_CUT_SIZE],
            len: 0,
            signature: 0,
        }
    }

    pub fn trivial(var: Var) -> Cut {
        let mut cut = Cut::empty();
        cut.leaves[0] = var;
        cut.len = 1;
        cut.signature = bit(var);
        cut
    }

    /// Port of `If_CutOrder` and `If_ObjCutSignCompute` (ifCut.c, if.h): the cut on `leaves` in ascending order.
    ///
    /// # Panics
    /// If there are more than [`MAX_CUT_SIZE`] leaves or a leaf repeats.
    pub fn from_leaves(leaves: &[Var]) -> Cut {
        assert!(
            leaves.len() <= MAX_CUT_SIZE,
            "a cut holds at most {MAX_CUT_SIZE} leaves, got {}",
            leaves.len()
        );
        let mut cut = Cut::empty();
        cut.leaves[..leaves.len()].copy_from_slice(leaves);
        cut.leaves[..leaves.len()].sort_unstable();
        assert!(
            cut.leaves[..leaves.len()].windows(2).all(|w| w[0] != w[1]),
            "cut leaves {leaves:?} repeat"
        );
        cut.len = leaves.len() as u8;
        cut.signature = leaves.iter().fold(0, |acc, &leaf| acc | bit(leaf));
        cut
    }

    pub fn signature(&self) -> u32 {
        self.signature
    }

    /// Sorted ascending, without duplicates.
    pub fn leaves(&self) -> &[Var] {
        &self.leaves[..self.len as usize]
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Port of `If_CutMergeOrdered` (ifCut.c) behind the signature pre-check of `If_ObjPerformMappingAnd`:
    /// the union of both leaf sets, or `None` when it exceeds `max_size` leaves.
    pub fn merge(&self, other: &Cut, max_size: usize) -> Option<Cut> {
        debug_assert!(max_size <= MAX_CUT_SIZE);
        if (self.signature | other.signature).count_ones() as usize > max_size {
            return None;
        }
        let (a, b) = (self.leaves(), other.leaves());
        let mut out = Cut::empty();
        let (mut i, mut j, mut n) = (0, 0, 0);
        while i < a.len() || j < b.len() {
            let next = match (a.get(i), b.get(j)) {
                (Some(&x), Some(&y)) if x == y => {
                    i += 1;
                    j += 1;
                    x
                }
                (Some(&x), Some(&y)) if x < y => {
                    i += 1;
                    x
                }
                (Some(_), Some(&y)) => {
                    j += 1;
                    y
                }
                (Some(&x), None) => {
                    i += 1;
                    x
                }
                (None, Some(&y)) => {
                    j += 1;
                    y
                }
                (None, None) => unreachable!("loop condition"),
            };
            if n == max_size {
                return None;
            }
            out.leaves[n] = next;
            n += 1;
        }
        out.len = n as u8;
        out.signature = self.signature | other.signature;
        Some(out)
    }

    /// Port of `If_CutCheckDominance` (ifCut.c) behind its signature test: `self`'s leaves are a subset of `other`'s.
    pub fn dominates(&self, other: &Cut) -> bool {
        if self.len > other.len || self.signature & !other.signature != 0 {
            return false;
        }
        let mut theirs = other.leaves().iter();
        self.leaves()
            .iter()
            .all(|leaf| theirs.by_ref().any(|candidate| candidate == leaf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn cut(leaves: &[usize]) -> Cut {
        leaves.iter().fold(Cut::empty(), |acc, &leaf| {
            acc.merge(&Cut::trivial(Var::from_index(leaf)), MAX_CUT_SIZE)
                .expect("test cuts fit")
        })
    }

    #[rstest]
    #[case(&[1, 2], &[2, 3], 3, Some(vec![1, 2, 3]))]
    #[case(&[1, 2], &[3, 4], 3, None)]
    #[case(&[1], &[1], 1, Some(vec![1]))]
    #[case(&[1, 5, 9], &[2, 5], 4, Some(vec![1, 2, 5, 9]))]
    #[case::signature_collision(&[1, 65], &[129], 2, None)]
    fn merge_cases(
        #[case] a: &[usize],
        #[case] b: &[usize],
        #[case] max: usize,
        #[case] expected: Option<Vec<usize>>,
    ) {
        let merged = cut(a)
            .merge(&cut(b), max)
            .map(|c| c.leaves().iter().map(|v| v.index()).collect::<Vec<_>>());
        assert_eq!(merged, expected);
    }

    #[rstest]
    #[case(&[1, 2], &[1, 2, 3], true)]
    #[case(&[1, 4], &[1, 2, 3], false)]
    fn dominance(#[case] a: &[usize], #[case] b: &[usize], #[case] expected: bool) {
        assert_eq!(cut(a).dominates(&cut(b)), expected);
    }
}
