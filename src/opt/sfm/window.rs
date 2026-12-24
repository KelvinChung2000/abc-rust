//! Window computation around a pivot node (ABC's `opt/sfm/sfmWin.c`).

use crate::opt::sfm::ntk::{Network, ObjId, Stamps};

/// The window of one pivot.
#[derive(Debug)]
pub struct Window {
    pub pivot: ObjId,
    /// Divisor candidates: TFI and non-topological divisors minus the pivot and its fanins.
    pub divs: Vec<ObjId>,
    /// Roots of the TFO part of the window.
    pub roots: Vec<ObjId>,
    /// TFO of the pivot up to the roots, without the pivot.
    pub tfo: Vec<ObjId>,
    /// Every window object in an order where fanins precede fanouts within each TFI pass.
    pub order: Vec<ObjId>,
}

/// Window limits taken from [`super::MfsParams`].
#[derive(Copy, Clone, Debug)]
pub struct WindowLimits {
    pub tfo_levels: u32,
    pub fanout_max: usize,
    pub window_size_max: Option<usize>,
    /// ABC's `nLevelMax`: the largest level plus the allowed growth.
    pub level_max: i32,
}

/// Traversal state reused across windows (ABC's `vTravIds`, `vTravIds2` and `vCounts`).
#[derive(Debug)]
pub struct WindowBuilder {
    stamps: Stamps,
    stamps2: Stamps,
    counts: Vec<usize>,
    /// Every object whose fanins or fanouts the last [`WindowBuilder::create`] read. It read
    /// the levels and fanin counts of their fanouts too, and no other object.
    visited: Vec<ObjId>,
}

impl WindowBuilder {
    pub fn new(obj_count: usize) -> WindowBuilder {
        WindowBuilder {
            stamps: Stamps::new(obj_count),
            stamps2: Stamps::new(obj_count),
            counts: vec![0; obj_count],
            visited: Vec::new(),
        }
    }

    pub fn visited(&self) -> &[ObjId] {
        &self.visited
    }

    /// Port of Sfm_NtkCollectTfi_rec (sfmWin.c). Returns `true` once `nodes` outgrows `limit`.
    fn collect_tfi(
        &mut self,
        ntk: &Network,
        node: ObjId,
        nodes: &mut Vec<ObjId>,
        limit: Option<usize>,
    ) -> bool {
        if self.stamps.is_current(node) {
            return false;
        }
        self.stamps.mark(node);
        self.visited.push(node);
        for &fanin in ntk.fanins(node) {
            if self.collect_tfi(ntk, fanin, nodes, limit) {
                return true;
            }
        }
        nodes.push(node);
        limit.is_some_and(|max| nodes.len() > max)
    }

    /// Port of Sfm_NtkCheckRoot (sfmWin.c).
    fn is_root(ntk: &Network, node: ObjId, level_max: i32, fanout_max: usize) -> bool {
        let fanouts = ntk.fanouts(node);
        if fanouts.is_empty() || fanouts.len() > fanout_max {
            return true;
        }
        fanouts
            .iter()
            .any(|&f| ntk.is_po(f) || ntk.level(f) > level_max)
    }

    /// Port of Sfm_NtkComputeRoots_rec (sfmWin.c).
    fn compute_roots(
        &mut self,
        ntk: &Network,
        node: ObjId,
        level_max: i32,
        fanout_max: usize,
        window: &mut Window,
    ) {
        assert!(
            ntk.is_node(node),
            "TFO exploration reached non-node {node:?}"
        );
        if self.stamps.is_current(node) {
            return;
        }
        self.stamps.mark(node);
        self.visited.push(node);
        if node != window.pivot {
            window.tfo.push(node);
        }
        if Self::is_root(ntk, node, level_max, fanout_max) {
            window.roots.push(node);
        } else {
            for &fanout in ntk.fanouts(node) {
                self.compute_roots(ntk, fanout, level_max, fanout_max, window);
            }
        }
    }

    /// Port of Sfm_NtkAddDivisors (sfmWin.c): fanouts of `node` whose fanins are all
    /// divisors become divisors.
    fn add_divisors(
        &mut self,
        ntk: &Network,
        node: ObjId,
        level_max: i32,
        fanout_max: usize,
        divs: &mut Vec<ObjId>,
    ) {
        for (i, &fanout) in ntk.fanouts(node).iter().enumerate() {
            if fanout_max != 0 && i > fanout_max {
                return;
            }
            if self.stamps.is_current(fanout) || ntk.is_po(fanout) || ntk.level(fanout) > level_max
            {
                continue;
            }
            if ntk.fanin_count(fanout) == 1 {
                divs.push(fanout);
            } else if !self.stamps2.is_current(fanout) {
                assert!(ntk.fanin_count(fanout) > 1, "multi-input fanout expected");
                self.stamps2.mark(fanout);
                self.counts[fanout.index()] = ntk.fanin_count(fanout) - 1;
            } else {
                let count = &mut self.counts[fanout.index()];
                *count -= 1;
                if *count == 0 {
                    divs.push(fanout);
                }
            }
        }
    }

    /// Port of Sfm_ObjIsUseful (sfmWin.c).
    fn is_useful(ntk: &Network, node: ObjId) -> bool {
        !ntk.is_fixed(node) || ntk.fanouts(node).iter().any(|&f| !ntk.is_fixed(f))
    }

    /// Port of Sfm_NtkCreateWindow (sfmWin.c). Returns `None` when the TFI of the pivot
    /// exceeds the window size.
    pub fn create(&mut self, ntk: &Network, pivot: ObjId, limits: &WindowLimits) -> Option<Window> {
        assert!(ntk.is_node(pivot), "window pivot {pivot:?} must be a node");
        let win_max = limits.window_size_max;
        let below_max = |len: usize| win_max.is_none_or(|max| len < max);
        let mut window = Window {
            pivot,
            divs: Vec::new(),
            roots: Vec::new(),
            tfo: Vec::new(),
            order: Vec::new(),
        };
        self.visited.clear();
        self.stamps.advance();
        let mut nodes = Vec::new();
        if self.collect_tfi(ntk, pivot, &mut nodes, win_max) {
            return None;
        }
        let mut divs = nodes;
        divs.pop();
        if below_max(divs.len()) {
            self.stamps2.advance();
            let level = limits.level_max - ntk.level_r(pivot);
            let mut i = 0;
            while i < divs.len() {
                if below_max(divs.len()) {
                    let div = divs[i];
                    self.add_divisors(ntk, div, level, limits.fanout_max, &mut divs);
                }
                i += 1;
            }
        }
        self.visited.extend_from_slice(&divs);
        if let Some(max) = win_max {
            divs.truncate(max);
        }
        self.stamps2.advance();
        self.stamps2.mark(pivot);
        for &fanin in ntk.fanins(pivot) {
            self.stamps2.mark(fanin);
        }
        divs.retain(|&d| !self.stamps2.is_current(d) && Self::is_useful(ntk, d));
        window.divs = divs;

        let tfo_level = ntk.level(pivot) + limits.tfo_levels as i32;
        if limits.tfo_levels > 0 && !Self::is_root(ntk, pivot, tfo_level, limits.fanout_max) {
            self.stamps.advance();
            self.compute_roots(ntk, pivot, tfo_level, limits.fanout_max, &mut window);
            assert!(
                !window.roots.is_empty() && !window.tfo.is_empty(),
                "a non-root pivot has a TFO"
            );
            self.stamps.advance();
            let sources: Vec<ObjId> = window
                .roots
                .iter()
                .chain(&window.tfo)
                .chain(&window.divs)
                .copied()
                .collect();
            let mut order = Vec::new();
            let overflow = sources
                .into_iter()
                .any(|obj| self.collect_tfi(ntk, obj, &mut order, win_max));
            if overflow {
                window.roots.clear();
                window.tfo.clear();
            } else {
                window.order = order;
            }
        }
        if window.order.is_empty() {
            self.stamps.advance();
            let mut order = Vec::new();
            self.collect_tfi(ntk, pivot, &mut order, None);
            for &div in &window.divs {
                self.collect_tfi(ntk, div, &mut order, None);
            }
            window.order = order;
        }
        Some(window)
    }
}
