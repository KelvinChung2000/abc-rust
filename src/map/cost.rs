//! Cut delay, area and edge costs: ifTime.c and ifCut.c.

use crate::aig::Var;
use crate::map::cuts::{Cut, MAX_CUT_SIZE};
use crate::map::mapper::{EPSILON, FLOAT_LARGE, Mapper};

/// `(float)1e32`, the area-flow saturation of `If_CutAreaFlow`.
const FLOW_LIMIT: f32 = 1e32;

impl Mapper<'_> {
    /// Port of `If_CutSortInputPins` (ifTime.c): leaf positions by arrival, latest first (selection sort).
    fn sort_input_pins(&self, root: Var, cut: &Cut) -> [usize; MAX_CUT_SIZE] {
        let leaves = cut.leaves();
        let mut perm = [0usize; MAX_CUT_SIZE];
        let mut delays = [0f32; MAX_CUT_SIZE];
        for (i, leaf) in leaves.iter().enumerate() {
            perm[i] = i;
            delays[i] = self.arrival_at(*leaf, root);
        }
        for i in 0..leaves.len().saturating_sub(1) {
            let mut best = i;
            for j in i + 1..leaves.len() {
                if delays[perm[j]] > delays[perm[best]] {
                    best = j;
                }
            }
            perm.swap(i, best);
        }
        perm
    }

    /// Port of `If_CutDelay` (ifTime.c) for a LUT library, with the wires from `cut` to `root`.
    pub(super) fn cut_delay(&self, root: Var, cut: &Cut) -> f32 {
        let pin_delays = self.lut.delay_of(cut.len());
        let mut delay = -FLOAT_LARGE;
        let leaves = cut.leaves();
        if self.lut.per_pin() {
            let perm = self.sort_input_pins(root, cut);
            for (i, &pin_delay) in pin_delays.iter().enumerate() {
                let current = self.arrival_at(leaves[perm[i]], root) + pin_delay;
                if current > delay {
                    delay = current;
                }
            }
        } else {
            for leaf in leaves {
                let current = self.arrival_at(*leaf, root) + pin_delays[0];
                if current > delay {
                    delay = current;
                }
            }
        }
        delay
    }

    /// Port of `If_CutPropagateRequired` (ifTime.c) for a LUT library.
    pub(super) fn propagate_required(&mut self, var: Var) {
        let cut = self.best[var.index()].cut;
        let required = self.required[var.index()];
        let leaves = cut.leaves();
        let pin_delays = self.lut.delay_of(cut.len());
        let mut updates = [(Var::CONST, 0f32); MAX_CUT_SIZE];
        if self.lut.per_pin() {
            let perm = self.sort_input_pins(var, &cut);
            for (i, &pin_delay) in pin_delays.iter().enumerate() {
                let leaf = leaves[perm[i]];
                updates[i] = (leaf, required - pin_delay - self.wire(leaf, var));
            }
        } else {
            for (i, &leaf) in leaves.iter().enumerate() {
                updates[i] = (leaf, required - pin_delays[0] - self.wire(leaf, var));
            }
        }
        for &(leaf, value) in &updates[..leaves.len()] {
            let slot = &mut self.required[leaf.index()];
            if value < *slot {
                *slot = value;
            }
        }
    }

    fn flow(&self, cut: &Cut, start: f32, cost: impl Fn(&Self, Var) -> f32) -> f32 {
        let mut flow = start;
        for &leaf in cut.leaves() {
            let add_on = if self.refs[leaf.index()] == 0 || leaf == Var::CONST {
                cost(self, leaf)
            } else {
                let est = self.est_refs[leaf.index()];
                assert!(est > EPSILON, "referenced leaf {leaf:?} has EstRefs {est}");
                cost(self, leaf) / est
            };
            if flow >= FLOW_LIMIT || add_on >= FLOW_LIMIT {
                flow = FLOW_LIMIT;
            } else {
                flow += add_on;
                if flow > FLOW_LIMIT {
                    flow = FLOW_LIMIT;
                }
            }
        }
        flow
    }

    /// Port of `If_CutAreaFlow` (ifCut.c).
    pub(super) fn area_flow(&self, cut: &Cut) -> f32 {
        self.flow(cut, self.lut.area(cut.len()), |m, leaf| {
            m.best[leaf.index()].area
        })
    }

    /// Port of `If_CutEdgeFlow` (ifCut.c).
    pub(super) fn edge_flow(&self, cut: &Cut) -> f32 {
        self.flow(cut, cut.len() as f32, |m, leaf| m.best[leaf.index()].edge)
    }

    /// Port of `If_CutAreaDeref` and `If_CutEdgeDeref` (ifCut.c); `cost` is the per-LUT cost.
    fn deref(&mut self, cut: &Cut, cost: fn(&Self, &Cut) -> f32) -> f32 {
        let mut total = cost(self, cut);
        for &leaf in cut.leaves() {
            let i = leaf.index();
            assert!(self.refs[i] > 0, "dereferencing unreferenced leaf {leaf:?}");
            self.refs[i] -= 1;
            if self.refs[i] > 0 || !self.is_and(leaf) {
                continue;
            }
            let leaf_cut = self.best[leaf.index()].cut;
            total += self.deref(&leaf_cut, cost);
        }
        total
    }

    /// Port of `If_CutAreaRef` and `If_CutEdgeRef` (ifCut.c); `cost` is the per-LUT cost.
    fn reference(&mut self, cut: &Cut, cost: fn(&Self, &Cut) -> f32) -> f32 {
        let mut total = cost(self, cut);
        for &leaf in cut.leaves() {
            let i = leaf.index();
            assert!(self.refs[i] >= 0, "leaf {leaf:?} has negative references");
            self.refs[i] += 1;
            if self.refs[i] > 1 || !self.is_and(leaf) {
                continue;
            }
            let leaf_cut = self.best[leaf.index()].cut;
            total += self.reference(&leaf_cut, cost);
        }
        total
    }

    fn lut_area(&self, cut: &Cut) -> f32 {
        self.lut.area(cut.len())
    }

    fn lut_edges(&self, cut: &Cut) -> f32 {
        cut.len() as f32
    }

    /// Port of `If_CutAreaDeref` (ifCut.c).
    pub(super) fn area_deref(&mut self, cut: &Cut) -> f32 {
        self.deref(cut, Self::lut_area)
    }

    /// Port of `If_CutAreaRef` (ifCut.c).
    pub(super) fn area_ref(&mut self, cut: &Cut) -> f32 {
        self.reference(cut, Self::lut_area)
    }

    /// Port of `If_CutAreaDerefed` (ifCut.c).
    pub(super) fn area_derefed(&mut self, cut: &Cut) -> f32 {
        if cut.len() < 2 {
            return 0.0;
        }
        self.reference(cut, Self::lut_area);
        self.deref(cut, Self::lut_area)
    }

    /// Port of `If_CutAreaRefed` (ifCut.c).
    pub(super) fn area_refed(&mut self, cut: &Cut) -> f32 {
        if cut.len() < 2 {
            return 0.0;
        }
        self.deref(cut, Self::lut_area);
        self.reference(cut, Self::lut_area)
    }

    /// Port of `If_CutEdgeDerefed` (ifCut.c).
    pub(super) fn edge_derefed(&mut self, cut: &Cut) -> f32 {
        if cut.len() < 2 {
            return cut.len() as f32;
        }
        self.reference(cut, Self::lut_edges);
        self.deref(cut, Self::lut_edges)
    }
}
