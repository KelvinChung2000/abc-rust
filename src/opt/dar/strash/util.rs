//! Traversals of ABC's aigDfs.c, aigDup.c, aigMan.c, aigTruth.c, aigWin.c and aigCheck.c.

use super::{ObjId, ObjKind, Signal, StrashAig, remove_last_occurrence};
use crate::truth::{KIT_ELEMENTARY, kit_word_count};

impl StrashAig {
    /// Port of Aig_ManCleanup (aigMan.c). Returns the number of removed nodes.
    pub(crate) fn cleanup(&mut self) -> usize {
        let before = self.num_nodes();
        let dangling: Vec<ObjId> = (0..self.num_ids())
            .map(ObjId::from_index)
            .filter(|&id| self.exists(id) && self.is_node(id) && self.refs(id) == 0)
            .collect();
        for id in dangling {
            self.delete_rec(id, true);
        }
        before - self.num_nodes()
    }

    /// Port of Aig_ManDupDfs_rec (aigDup.c) without choices.
    fn dup_dfs_rec(&self, new: &mut StrashAig, copy: &mut [Option<Signal>], id: ObjId) -> Signal {
        if let Some(signal) = copy[id.index()] {
            return signal;
        }
        let fanin0 = self.fanin0(id);
        self.dup_dfs_rec(new, copy, fanin0);
        let child0 = self.child0_copy(copy, id);
        if self.is_buf(id) {
            copy[id.index()] = Some(child0);
            return child0;
        }
        let fanin1 = self.fanin1(id);
        self.dup_dfs_rec(new, copy, fanin1);
        let child1 = self.child1_copy(copy, id);
        let result = new.and(child0, child1);
        copy[id.index()] = Some(result);
        result
    }

    fn child0_copy(&self, copy: &[Option<Signal>], id: ObjId) -> Signal {
        let child = self.child0(id);
        copy[child.id().index()]
            .expect("fanin copied before its fanout")
            .not_cond(child.is_complemented())
    }

    fn child1_copy(&self, copy: &[Option<Signal>], id: ObjId) -> Signal {
        let child = self.child1(id);
        copy[child.id().index()]
            .expect("fanin copied before its fanout")
            .not_cond(child.is_complemented())
    }

    /// Port of Aig_ManDupDfs (aigDup.c) for AIGs without choices or timing.
    pub(crate) fn dup_dfs(&self) -> StrashAig {
        let mut new = StrashAig::new();
        let mut copy: Vec<Option<Signal>> = vec![None; self.num_ids()];
        copy[ObjId::CONST1.index()] = Some(Signal::CONST1);
        for index in 0..self.num_ids() {
            let id = ObjId::from_index(index);
            if !self.exists(id) {
                continue;
            }
            match self.kind(id) {
                ObjKind::Ci => {
                    let ci = new.create_ci();
                    new.set_level(ci, self.level(id));
                    copy[index] = Some(Signal::new(ci, false));
                }
                ObjKind::Co => {
                    self.dup_dfs_rec(&mut new, &mut copy, self.fanin0(id));
                    let driver = self.child0_copy(&copy, id);
                    let co = new.create_co(driver);
                    copy[index] = Some(Signal::new(co, false));
                }
                ObjKind::Const1 | ObjKind::Buf | ObjKind::And => {}
            }
        }
        assert!(
            self.num_bufs != 0 || self.num_nodes() == new.num_nodes(),
            "Aig_ManDupDfs(): node count changed without buffers"
        );
        new.cleanup();
        new.check();
        new
    }

    /// Port of Aig_ConeCountAndMark_rec (aigDfs.c).
    fn cone_count_and_mark_rec(&mut self, id: ObjId) -> usize {
        if !self.is_node(id) || self.mark_a(id) {
            return 0;
        }
        let count = 1
            + self.cone_count_and_mark_rec(self.fanin0(id))
            + self.cone_count_and_mark_rec(self.fanin1(id));
        assert!(!self.mark_a(id), "combinational loop at {id:?}");
        self.set_mark_a(id, true);
        count
    }

    /// Port of Aig_ConeUnmark_rec (aigDfs.c).
    fn cone_unmark_rec(&mut self, id: ObjId) {
        if !self.is_node(id) || !self.mark_a(id) {
            return;
        }
        self.cone_unmark_rec(self.fanin0(id));
        self.cone_unmark_rec(self.fanin1(id));
        self.set_mark_a(id, false);
    }

    /// Port of Aig_DagSize (aigDfs.c).
    pub(crate) fn dag_size(&mut self, id: ObjId) -> usize {
        let count = self.cone_count_and_mark_rec(id);
        self.cone_unmark_rec(id);
        count
    }

    /// Port of Aig_ObjCollectCut_rec (aigDfs.c).
    fn collect_cut_rec(&mut self, id: ObjId, nodes: &mut Vec<ObjId>) {
        if self.mark_a(id) {
            return;
        }
        self.set_mark_a(id, true);
        assert!(self.is_node(id), "cut collection left the cut at {id:?}");
        self.collect_cut_rec(self.fanin0(id), nodes);
        self.collect_cut_rec(self.fanin1(id), nodes);
        nodes.push(id);
    }

    /// Port of Aig_ObjCollectCut (aigDfs.c): internal nodes of the cut in DFS order.
    pub(crate) fn collect_cut(&mut self, root: ObjId, leaves: &[ObjId]) -> Vec<ObjId> {
        let mut nodes = Vec::new();
        for &leaf in leaves {
            assert!(!self.mark_a(leaf), "cut leaf {leaf:?} already marked");
            self.set_mark_a(leaf, true);
        }
        self.collect_cut_rec(root, &mut nodes);
        for &node in &nodes {
            self.set_mark_a(node, false);
        }
        for &leaf in leaves {
            self.set_mark_a(leaf, false);
        }
        nodes
    }

    /// Port of Aig_ManCutTruth (aigTruth.c): truth table of `root` over `leaves`, with `nodes`
    /// from [`StrashAig::collect_cut`].
    pub(crate) fn cut_truth(&self, root: ObjId, leaves: &[ObjId], nodes: &[ObjId]) -> Vec<u32> {
        assert!(nodes.is_empty() || nodes.last() == Some(&root));
        let num_words = kit_word_count(leaves.len());
        let mut slots: rustc_hash::FxHashMap<ObjId, usize> = rustc_hash::FxHashMap::default();
        let mut store = vec![0u32; (leaves.len() + nodes.len()) * num_words];
        for (var, &leaf) in leaves.iter().enumerate() {
            let words = &mut store[var * num_words..(var + 1) * num_words];
            for (k, word) in words.iter_mut().enumerate() {
                *word = if var < 5 {
                    KIT_ELEMENTARY[var]
                } else if k & (1 << (var - 5)) != 0 {
                    u32::MAX
                } else {
                    0
                };
            }
            slots.insert(leaf, var);
        }
        for (position, &node) in nodes.iter().enumerate() {
            let slot = leaves.len() + position;
            let slot0 = slots[&self.fanin0(node)];
            let slot1 = slots[&self.fanin1(node)];
            let compl0 = self.child0(node).is_complemented();
            let compl1 = self.child1(node).is_complemented();
            for k in 0..num_words {
                let word0 = store[slot0 * num_words + k];
                let word1 = store[slot1 * num_words + k];
                let word0 = if compl0 { !word0 } else { word0 };
                let word1 = if compl1 { !word1 } else { word1 };
                store[slot * num_words + k] = word0 & word1;
            }
            slots.insert(node, slot);
        }
        let slot = slots[&root];
        store[slot * num_words..(slot + 1) * num_words].to_vec()
    }

    /// Port of Aig_NodeGetLeafCostOne (aigWin.c).
    fn leaf_cost(&self, id: ObjId, fanout_limit: u32) -> u32 {
        assert!(self.mark_a(id));
        if self.is_ci(id) {
            return 999;
        }
        let cost =
            u32::from(!self.mark_a(self.fanin0(id))) + u32::from(!self.mark_a(self.fanin1(id)));
        if cost < 2 {
            return cost;
        }
        if self.refs(id) > fanout_limit {
            return 999;
        }
        cost
    }

    /// Port of Aig_ManFindCut_int (aigWin.c).
    fn find_cut_step(
        &mut self,
        front: &mut Vec<ObjId>,
        visited: &mut Vec<ObjId>,
        size_limit: usize,
        fanout_limit: u32,
    ) -> bool {
        let mut cost_best = 100;
        let mut best: Option<ObjId> = None;
        for &node in front.iter() {
            let cost = self.leaf_cost(node, fanout_limit);
            let better = cost_best > cost
                || (cost_best == cost
                    && best.is_some_and(|best| self.level(node) > self.level(best)));
            if better {
                cost_best = cost;
                best = Some(node);
            }
            if cost_best == 0 {
                break;
            }
        }
        let Some(best) = best else { return false };
        assert!(cost_best < 3);
        if front.len() - 1 + cost_best as usize > size_limit {
            return false;
        }
        assert!(self.is_node(best));
        remove_last_occurrence(front, best);
        for next in [self.fanin0(best), self.fanin1(best)] {
            if !self.mark_a(next) {
                self.set_mark_a(next, true);
                front.push(next);
                visited.push(next);
            }
        }
        assert!(front.len() <= size_limit);
        true
    }

    /// Port of Aig_ManFindCut (aigWin.c): a reconvergence-driven cut of `root` left in `front`.
    pub(crate) fn find_cut(
        &mut self,
        root: ObjId,
        front: &mut Vec<ObjId>,
        size_limit: usize,
        fanout_limit: u32,
    ) {
        assert!(self.is_node(root));
        let fanin0 = self.fanin0(root);
        let fanin1 = self.fanin1(root);
        front.clear();
        front.push(fanin0);
        front.push(fanin1);
        let mut visited = vec![root, fanin0, fanin1];
        for id in [root, fanin0, fanin1] {
            assert!(!self.mark_a(id));
            self.set_mark_a(id, true);
        }
        while self.find_cut_step(front, &mut visited, size_limit, fanout_limit) {}
        assert!(front.len() <= size_limit);
        for id in visited {
            self.set_mark_a(id, false);
        }
    }

    /// Port of Aig_ManCheck (aigCheck.c) and Aig_ManCheckPhase (aigUtil.c); panics on failure.
    pub(crate) fn check(&self) {
        for &ci in &self.cis {
            let obj = self.obj(ci);
            assert!(
                obj.fanin0.is_none() && obj.fanin1.is_none(),
                "Aig_ManCheck: CI {ci:?} has fanins"
            );
        }
        for &co in &self.cos {
            let obj = self.obj(co);
            assert!(
                obj.fanin0.is_some() && obj.fanin1.is_none(),
                "Aig_ManCheck: CO {co:?} has wrong fanins"
            );
        }
        let mut counted = [0usize; 5];
        for (index, obj) in self.objs.iter().enumerate() {
            let Some(obj) = obj else { continue };
            counted[obj.kind as usize] += 1;
            if obj.kind != ObjKind::And {
                continue;
            }
            let id = ObjId::from_index(index);
            let (Some(f0), Some(f1)) = (obj.fanin0, obj.fanin1) else {
                panic!("Aig_ManCheck: node {id:?} has a NULL fanin");
            };
            assert!(
                f0.id() < f1.id(),
                "Aig_ManCheck: node {id:?} has wrong fanin order"
            );
            assert_eq!(
                self.table_lookup(f0, f1),
                Some(id),
                "Aig_ManCheck: node {id:?} is not in the strash table"
            );
            assert_eq!(
                obj.phase,
                self.phase_real(f0) & self.phase_real(f1),
                "Aig_ManCheckPhase: wrong phase of {id:?}"
            );
        }
        assert_eq!(counted[ObjKind::Ci as usize], self.cis.len());
        assert_eq!(counted[ObjKind::Co as usize], self.cos.len());
        assert_eq!(counted[ObjKind::And as usize], self.num_ands);
        assert_eq!(counted[ObjKind::Buf as usize], self.num_bufs);
    }
}
