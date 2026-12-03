use crate::aig::Var;
use crate::io::PairRule;
use crate::map::cuts::Cut;
use crate::map::mapper::Mapper;

/// Leaves read by more mapped LUTs than this yield no partner.
const SHARED_FANOUT_CAP: usize = 256;

impl Mapper<'_> {
    /// Rebuilds the leaf-to-reader index from the mapping that `refs` marks.
    pub(super) fn index_siblings(&mut self) {
        self.siblings.iter_mut().for_each(Vec::clear);
        for index in 0..self.siblings.len() {
            let root = Var::from_index(index);
            if self.refs[index] == 0 || !self.is_and(root) {
                continue;
            }
            for &leaf in self.best[index].cut.leaves() {
                self.siblings[leaf.index()].push(root);
            }
        }
    }

    pub(super) fn paired(&self, rule: PairRule, root: Var, cut: &Cut) -> bool {
        if cut.len() > rule.max_leaves {
            return false;
        }
        cut.leaves().iter().any(|leaf| {
            let readers = &self.siblings[leaf.index()];
            readers.len() <= SHARED_FANOUT_CAP
                && readers.iter().any(|&other| {
                    let other_cut = &self.best[other.index()].cut;
                    other != root
                        && self.refs[other.index()] > 0
                        && other_cut.len() <= rule.max_leaves
                        && !cut.leaves().contains(&other)
                        && cut.merge(other_cut, rule.max_union).is_some()
                })
        })
    }
}
