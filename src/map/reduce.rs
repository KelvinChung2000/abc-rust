//! Expand-reduce of the selected cuts: ifReduce.c.

use crate::aig::Var;
use crate::map::cuts::Cut;
use crate::map::lut_map::{RoundKind, RoundReport};
use crate::map::mapper::{EPSILON, Mapper};
use crate::map::subject::Step;

/// The node-local work lists of `If_ManImproveExpand`.
struct Expansion {
    front: Vec<Var>,
    front_old: Vec<Var>,
    visited: Vec<Var>,
    marked: Vec<bool>,
}

impl Mapper<'_> {
    /// Port of `If_ManImproveMapping` (ifReduce.c).
    pub(super) fn improve_mapping(&mut self) -> RoundReport {
        let mut work = Expansion {
            front: Vec::with_capacity(self.lut_size),
            front_old: Vec::with_capacity(self.lut_size),
            visited: Vec::new(),
            marked: vec![false; self.subject.aig.num_vars()],
        };
        let subject = self.subject;
        for &step in &subject.steps {
            if let Step::And(var) = step {
                self.improve_node(var, &mut work);
            }
        }
        self.compute_required();
        self.report(RoundKind::ExpandReduce)
    }

    /// Port of `If_ManImproveNodeExpand` (ifReduce.c).
    fn improve_node(&mut self, var: Var, work: &mut Expansion) {
        let v = var.index();
        let delay = self.cut_delay(var, &self.best[v].cut);
        self.best[v].delay = delay;
        debug_assert!(
            delay <= self.required[v] + EPSILON,
            "node {var:?} arrives at {delay} after its required time {}",
            self.required[v]
        );
        if self.refs[v] == 0 {
            return;
        }
        let delay_old = delay;
        let cut = self.best[v].cut;
        let area_before = self.area_refed(&cut);
        self.prepare(var, work);
        self.area_deref(&cut);
        self.fanin_compact(work);
        self.area_ref(&cut);
        for leaf in work.visited.drain(..) {
            work.marked[leaf.index()] = false;
        }
        self.update_cut(var, &work.front);
        let delay = self.cut_delay(var, &self.best[v].cut);
        self.best[v].delay = delay;
        let new_cut = self.best[v].cut;
        let area_after = self.area_refed(&new_cut);
        if area_after > area_before || delay > self.required[v] + EPSILON {
            self.update_cut(var, &work.front_old);
            self.best[v].delay = delay_old;
        }
    }

    /// Port of `If_ManImproveNodePrepare` (ifReduce.c).
    fn prepare(&self, var: Var, work: &mut Expansion) {
        work.front.clear();
        work.front_old.clear();
        work.visited.clear();
        for &leaf in self.best[var.index()].cut.leaves() {
            work.front.push(leaf);
            work.front_old.push(leaf);
            work.visited.push(leaf);
            work.marked[leaf.index()] = true;
        }
        self.mark_cone(var, work);
    }

    /// Port of `If_ManImproveMark_rec` (ifReduce.c).
    fn mark_cone(&self, var: Var, work: &mut Expansion) {
        if work.marked[var.index()] {
            return;
        }
        assert!(
            self.is_and(var),
            "the cone of a cut reached {var:?} outside its leaves"
        );
        let (fanin0, fanin1) = self.fanins(var);
        self.mark_cone(fanin0, work);
        self.mark_cone(fanin1, work);
        work.visited.push(var);
        work.marked[var.index()] = true;
    }

    /// Port of `If_ManImproveNodeUpdate` (ifReduce.c).
    fn update_cut(&mut self, var: Var, front: &[Var]) {
        let old = self.best[var.index()].cut;
        self.area_deref(&old);
        let new = Cut::from_leaves(front);
        self.best[var.index()].cut = new;
        self.area_ref(&new);
    }

    /// Port of `If_ManImproveNodeFaninCompact` (ifReduce.c).
    fn fanin_compact(&self, work: &mut Expansion) {
        loop {
            if self.compact_step(work, true) {
                continue;
            }
            if work.front.len() < self.lut_size && self.compact_step(work, false) {
                continue;
            }
            assert!(work.front.len() <= self.lut_size);
            return;
        }
    }

    /// Port of `If_ManImproveNodeFaninCompact0` (`grow_free`) and `If_ManImproveNodeFaninCompact1` (ifReduce.c).
    fn compact_step(&self, work: &mut Expansion, grow_free: bool) -> bool {
        for i in 0..work.front.len() {
            let node = work.front[i];
            if !self.is_and(node) {
                continue;
            }
            let (fanin0, fanin1) = self.fanins(node);
            if grow_free {
                // If_ManImproveNodeWillGrow
                if !work.marked[fanin0.index()] && !work.marked[fanin1.index()] {
                    continue;
                }
                if self.fanin_cost(node, work) <= 0 {
                    self.fanin_update(node, work);
                    return true;
                }
            } else if self.fanin_cost(node, work) < 0 {
                self.fanin_update(node, work);
                return true;
            }
        }
        false
    }

    /// Port of `If_ManImproveNodeFaninCost` (ifReduce.c).
    fn fanin_cost(&self, node: Var, work: &Expansion) -> i32 {
        let (fanin0, fanin1) = self.fanins(node);
        let mut cost = 0;
        if self.refs[node.index()] == 0 {
            cost -= 1;
        }
        for fanin in [fanin0, fanin1] {
            if !work.marked[fanin.index()] && self.refs[fanin.index()] == 0 {
                cost += 1;
            }
        }
        cost
    }

    /// Port of `If_ManImproveNodeFaninUpdate` (ifReduce.c).
    fn fanin_update(&self, node: Var, work: &mut Expansion) {
        let position = work
            .front
            .iter()
            .rposition(|&f| f == node)
            .expect("the expanded node is on the front");
        work.front.remove(position);
        let (fanin0, fanin1) = self.fanins(node);
        for fanin in [fanin0, fanin1] {
            if !work.marked[fanin.index()] {
                work.front.push(fanin);
                work.visited.push(fanin);
                work.marked[fanin.index()] = true;
            }
        }
    }
}
