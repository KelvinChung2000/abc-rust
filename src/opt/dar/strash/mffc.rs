//! Maximum fanout-free cone computations of ABC's aigMffc.c (power estimation off).

use super::{ObjId, ObjKind, StrashAig};

impl StrashAig {
    /// Whether the recursion continues into `fanin` whose reference count just hit zero.
    fn mffc_descends(&self, fanin: ObjId, level_min: u32) -> bool {
        level_min == 0 || self.level(fanin) > level_min
    }

    /// Port of Aig_NodeDeref_rec (aigMffc.c).
    fn deref_rec(&mut self, id: ObjId, level_min: u32) -> i32 {
        if self.is_ci(id) {
            return 0;
        }
        let mut counter = 0;
        let fanin0 = self.fanin0(id);
        assert!(self.refs(fanin0) > 0);
        self.dec_refs(fanin0);
        if self.refs(fanin0) == 0 && self.mffc_descends(fanin0, level_min) {
            counter += self.deref_rec(fanin0, level_min);
        }
        if self.is_buf(id) {
            return counter;
        }
        assert!(self.is_node(id));
        let fanin1 = self.fanin1(id);
        assert!(self.refs(fanin1) > 0);
        self.dec_refs(fanin1);
        if self.refs(fanin1) == 0 && self.mffc_descends(fanin1, level_min) {
            counter += self.deref_rec(fanin1, level_min);
        }
        counter + 1
    }

    /// Port of Aig_NodeRef_rec (aigMffc.c), with the labelling of Aig_NodeRefLabel_rec when
    /// `label` is set.
    fn ref_rec(&mut self, id: ObjId, level_min: u32, label: bool) -> i32 {
        if self.is_ci(id) {
            return 0;
        }
        if label {
            self.set_trav_id_current(id);
        }
        let mut counter = 0;
        let fanin0 = self.fanin0(id);
        let was_zero = self.refs(fanin0) == 0;
        self.inc_refs(fanin0);
        if was_zero && self.mffc_descends(fanin0, level_min) {
            counter += self.ref_rec(fanin0, level_min, label);
        }
        if self.is_buf(id) {
            return counter;
        }
        assert!(self.is_node(id));
        let fanin1 = self.fanin1(id);
        let was_zero = self.refs(fanin1) == 0;
        self.inc_refs(fanin1);
        if was_zero && self.mffc_descends(fanin1, level_min) {
            counter += self.ref_rec(fanin1, level_min, label);
        }
        counter + 1
    }

    /// Port of Aig_NodeMffcSupp_rec (aigMffc.c) with `pObjSkip = NULL`.
    fn mffc_supp_rec(
        &mut self,
        id: ObjId,
        level_min: u32,
        support: &mut Option<&mut Vec<ObjId>>,
        topmost: bool,
    ) {
        if self.is_trav_id_current(id) {
            return;
        }
        self.set_trav_id_current(id);
        if !topmost && (self.is_ci(id) || self.refs(id) > 0 || self.level(id) <= level_min) {
            if let Some(support) = support.as_mut() {
                support.push(id);
            }
            return;
        }
        assert!(self.is_node(id), "MFFC support reached {id:?}");
        let fanin0 = self.fanin0(id);
        let fanin1 = self.fanin1(id);
        self.mffc_supp_rec(fanin0, level_min, support, false);
        self.mffc_supp_rec(fanin1, level_min, support, false);
    }

    /// Port of Aig_NodeMffcSupp (aigMffc.c). Returns the MFFC size; `support` receives the leaves.
    pub(crate) fn mffc_supp(
        &mut self,
        id: ObjId,
        level_min: u32,
        mut support: Option<&mut Vec<ObjId>>,
    ) -> i32 {
        if let Some(support) = support.as_mut() {
            support.clear();
        }
        if !self.is_node(id) {
            if self.kind(id) == ObjKind::Ci
                && let Some(support) = support.as_mut()
            {
                support.push(id);
            }
            return 0;
        }
        self.increment_trav_id();
        let size1 = self.deref_rec(id, level_min);
        self.mffc_supp_rec(id, level_min, &mut support, true);
        let size2 = self.ref_rec(id, level_min, false);
        assert_eq!(size1, size2, "MFFC deref/ref mismatch");
        assert!(size1 > 0);
        size1
    }

    /// Port of Aig_NodeMffcLabel (aigMffc.c).
    pub(crate) fn mffc_label(&mut self, id: ObjId) -> i32 {
        assert!(self.is_node(id));
        self.increment_trav_id();
        let size1 = self.deref_rec(id, 0);
        let size2 = self.ref_rec(id, 0, true);
        assert_eq!(size1, size2, "MFFC deref/ref mismatch");
        assert!(size1 > 0);
        size1
    }

    /// Port of Aig_NodeMffcLabelCut (aigMffc.c).
    pub(crate) fn mffc_label_cut(&mut self, id: ObjId, leaves: &[ObjId]) -> i32 {
        assert!(self.is_node(id));
        self.increment_trav_id();
        for &leaf in leaves {
            self.inc_refs(leaf);
        }
        let size1 = self.deref_rec(id, 0);
        let size2 = self.ref_rec(id, 0, true);
        for &leaf in leaves {
            self.dec_refs(leaf);
        }
        assert_eq!(size1, size2, "MFFC deref/ref mismatch");
        assert!(size1 > 0);
        size1
    }
}
