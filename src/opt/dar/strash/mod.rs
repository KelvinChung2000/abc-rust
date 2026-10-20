//! Mutable structurally hashed AIG with fanouts and levels, the subset of ABC's `Aig_Man_t`
//! (src/aig/aig) that DAG-aware rewriting, refactoring and balancing use.
//!
//! Object ids are never reused: a deleted object leaves a hole, as `Vec_PtrWriteEntry(vObjs, Id,
//! NULL)` does in ABC, so loops bounded by the id count behave as ABC's do.

mod fanout;
mod mffc;
mod timing;
mod util;

use std::ops::Not;

use rustc_hash::FxHashMap;

use fanout::Fanouts;
use timing::ReverseLevels;

/// Index of an object in a [`StrashAig`].
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct ObjId(u32);

impl ObjId {
    pub(crate) const CONST1: ObjId = ObjId(0);

    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }

    pub(crate) fn from_index(index: usize) -> ObjId {
        ObjId(u32::try_from(index).expect("AIG object id exceeds u32"))
    }

    pub(crate) fn raw(self) -> u32 {
        self.0
    }
}

/// Possibly complemented reference to an object, ABC's complemented `Aig_Obj_t *`.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct Signal(u32);

impl Signal {
    pub(crate) const CONST1: Signal = Signal(0);
    pub(crate) const CONST0: Signal = Signal(1);

    pub(crate) fn new(id: ObjId, complemented: bool) -> Signal {
        Signal(id.0 * 2 + u32::from(complemented))
    }

    pub(crate) fn id(self) -> ObjId {
        ObjId(self.0 >> 1)
    }

    pub(crate) fn is_complemented(self) -> bool {
        self.0 & 1 == 1
    }

    pub(crate) fn not_cond(self, complement: bool) -> Signal {
        Signal(self.0 ^ u32::from(complement))
    }

    /// `Aig_ObjToLit`: 2 * id + complement.
    pub(crate) fn raw(self) -> u32 {
        self.0
    }
}

impl Not for Signal {
    type Output = Signal;

    fn not(self) -> Signal {
        Signal(self.0 ^ 1)
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum ObjKind {
    Const1,
    Ci,
    Co,
    Buf,
    And,
}

#[derive(Clone, Debug)]
struct Obj {
    kind: ObjKind,
    fanin0: Option<Signal>,
    fanin1: Option<Signal>,
    refs: u32,
    level: u32,
    /// Value under the all-zero input pattern.
    phase: bool,
    mark_a: bool,
    trav_id: u32,
}

impl Obj {
    fn new(kind: ObjKind) -> Obj {
        Obj {
            kind,
            fanin0: None,
            fanin1: None,
            refs: 0,
            level: 0,
            phase: false,
            mark_a: false,
            trav_id: 0,
        }
    }
}

/// Mutable AIG with structural hashing, optional fanout lists and optional reverse levels.
#[derive(Debug)]
pub(crate) struct StrashAig {
    objs: Vec<Option<Obj>>,
    cis: Vec<ObjId>,
    cos: Vec<ObjId>,
    table: FxHashMap<(Signal, Signal), ObjId>,
    fanouts: Option<Fanouts>,
    /// Buffers awaiting propagation (`vBufs`).
    bufs: Vec<ObjId>,
    reverse_levels: Option<ReverseLevels>,
    /// Scratch buckets of `Aig_ManUpdateLevel` / `Aig_ManUpdateReverseLevel` (`vLevels`).
    level_buckets: Vec<Vec<ObjId>>,
    trav_id: u32,
    num_ands: usize,
    num_bufs: usize,
}

impl StrashAig {
    /// Port of Aig_ManStart (aigMan.c).
    pub(crate) fn new() -> StrashAig {
        let mut const1 = Obj::new(ObjKind::Const1);
        const1.phase = true;
        StrashAig {
            objs: vec![Some(const1)],
            cis: Vec::new(),
            cos: Vec::new(),
            table: FxHashMap::default(),
            fanouts: None,
            bufs: Vec::new(),
            reverse_levels: None,
            level_buckets: Vec::new(),
            trav_id: 1,
            num_ands: 0,
            num_bufs: 0,
        }
    }

    fn obj(&self, id: ObjId) -> &Obj {
        self.objs[id.index()]
            .as_ref()
            .unwrap_or_else(|| panic!("AIG object {id:?} was deleted"))
    }

    fn obj_mut(&mut self, id: ObjId) -> &mut Obj {
        self.objs[id.index()]
            .as_mut()
            .unwrap_or_else(|| panic!("AIG object {id:?} was deleted"))
    }

    /// `Aig_ManObjNumMax`: number of ids ever allocated.
    pub(crate) fn num_ids(&self) -> usize {
        self.objs.len()
    }

    /// `Aig_ManNodeNum`.
    pub(crate) fn num_nodes(&self) -> usize {
        self.num_ands
    }

    pub(crate) fn exists(&self, id: ObjId) -> bool {
        self.objs[id.index()].is_some()
    }

    pub(crate) fn kind(&self, id: ObjId) -> ObjKind {
        self.obj(id).kind
    }

    pub(crate) fn is_node(&self, id: ObjId) -> bool {
        self.kind(id) == ObjKind::And
    }

    pub(crate) fn is_ci(&self, id: ObjId) -> bool {
        self.kind(id) == ObjKind::Ci
    }

    pub(crate) fn is_buf(&self, id: ObjId) -> bool {
        self.kind(id) == ObjKind::Buf
    }

    pub(crate) fn cis(&self) -> &[ObjId] {
        &self.cis
    }

    pub(crate) fn cos(&self) -> &[ObjId] {
        &self.cos
    }

    /// `Aig_ObjChild0`.
    pub(crate) fn child0(&self, id: ObjId) -> Signal {
        self.obj(id)
            .fanin0
            .unwrap_or_else(|| panic!("AIG object {id:?} has no fanin0"))
    }

    /// `Aig_ObjChild1`.
    pub(crate) fn child1(&self, id: ObjId) -> Signal {
        self.obj(id)
            .fanin1
            .unwrap_or_else(|| panic!("AIG object {id:?} has no fanin1"))
    }

    pub(crate) fn fanin0(&self, id: ObjId) -> ObjId {
        self.child0(id).id()
    }

    pub(crate) fn fanin1(&self, id: ObjId) -> ObjId {
        self.child1(id).id()
    }

    pub(crate) fn refs(&self, id: ObjId) -> u32 {
        self.obj(id).refs
    }

    pub(crate) fn level(&self, id: ObjId) -> u32 {
        self.obj(id).level
    }

    pub(crate) fn set_level(&mut self, id: ObjId, level: u32) {
        self.obj_mut(id).level = level;
    }

    pub(crate) fn phase(&self, id: ObjId) -> bool {
        self.obj(id).phase
    }

    /// `Aig_ObjPhaseReal`.
    pub(crate) fn phase_real(&self, signal: Signal) -> bool {
        self.phase(signal.id()) ^ signal.is_complemented()
    }

    pub(crate) fn mark_a(&self, id: ObjId) -> bool {
        self.obj(id).mark_a
    }

    pub(crate) fn set_mark_a(&mut self, id: ObjId, value: bool) {
        self.obj_mut(id).mark_a = value;
    }

    pub(crate) fn inc_refs(&mut self, id: ObjId) {
        self.obj_mut(id).refs += 1;
    }

    pub(crate) fn dec_refs(&mut self, id: ObjId) {
        let obj = self.obj_mut(id);
        obj.refs = obj
            .refs
            .checked_sub(1)
            .unwrap_or_else(|| panic!("reference count of {id:?} underflows"));
    }

    /// Port of Aig_ManIncrementTravId (aigUtil.c).
    pub(crate) fn increment_trav_id(&mut self) {
        // ABC resets data pointers at 2^30 traversals; that many traversals cannot occur here.
        assert!(self.trav_id < (1 << 30) - 1, "traversal id overflow");
        self.trav_id += 1;
    }

    pub(crate) fn is_trav_id_current(&self, id: ObjId) -> bool {
        self.obj(id).trav_id == self.trav_id
    }

    pub(crate) fn set_trav_id_current(&mut self, id: ObjId) {
        let trav_id = self.trav_id;
        self.obj_mut(id).trav_id = trav_id;
    }

    fn fetch(&mut self, kind: ObjKind) -> ObjId {
        let id = ObjId::from_index(self.objs.len());
        self.objs.push(Some(Obj::new(kind)));
        id
    }

    /// Port of Aig_ObjCreateCi (aigObj.c).
    pub(crate) fn create_ci(&mut self) -> ObjId {
        let id = self.fetch(ObjKind::Ci);
        self.cis.push(id);
        id
    }

    /// Port of Aig_ObjCreateCo (aigObj.c).
    pub(crate) fn create_co(&mut self, driver: Signal) -> ObjId {
        let id = self.fetch(ObjKind::Co);
        self.cos.push(id);
        self.connect(id, Some(driver), None);
        id
    }

    /// Port of Aig_ObjLevelNew (aig.h).
    fn level_new(&self, id: ObjId) -> u32 {
        let obj = self.obj(id);
        let level0 = self.level(obj.fanin0.expect("object without fanin0").id());
        match obj.fanin1 {
            Some(fanin1) => 1 + level0.max(self.level(fanin1.id())),
            None => level0,
        }
    }

    /// Port of Aig_ObjConnect (aigObj.c).
    fn connect(&mut self, id: ObjId, fanin0: Option<Signal>, fanin1: Option<Signal>) {
        assert!(
            self.kind(id) != ObjKind::Ci,
            "cannot connect fanins to a CI"
        );
        {
            let obj = self.obj_mut(id);
            obj.fanin0 = fanin0;
            obj.fanin1 = fanin1;
        }
        for (which, fanin) in [(0, fanin0), (1, fanin1)] {
            if let Some(fanin) = fanin {
                self.inc_refs(fanin.id());
                if let Some(fanouts) = self.fanouts.as_mut() {
                    fanouts.add(fanin.id(), id, which);
                }
            }
        }
        let level = self.level_new(id);
        let phase0 = fanin0.is_none_or(|s| self.phase_real(s));
        let phase1 = fanin1.is_none_or(|s| self.phase_real(s));
        let obj = self.obj_mut(id);
        obj.level = level;
        obj.phase = phase0 & phase1;
        if obj.kind == ObjKind::And {
            assert!(level > 0, "AND node {id:?} at level 0");
            let key = (fanin0.expect("AND fanin0"), fanin1.expect("AND fanin1"));
            let previous = self.table.insert(key, id);
            assert!(
                previous.is_none(),
                "structural hashing table already holds {key:?}"
            );
        }
    }

    /// Port of Aig_ObjDisconnect (aigObj.c).
    fn disconnect(&mut self, id: ObjId) {
        let (fanin0, fanin1, kind) = {
            let obj = self.obj(id);
            (obj.fanin0, obj.fanin1, obj.kind)
        };
        for (which, fanin) in [(0, fanin0), (1, fanin1)] {
            if let Some(fanin) = fanin {
                if let Some(fanouts) = self.fanouts.as_mut() {
                    fanouts.remove(fanin.id(), id, which);
                }
                self.dec_refs(fanin.id());
            }
        }
        if kind == ObjKind::And {
            let key = (fanin0.expect("AND fanin0"), fanin1.expect("AND fanin1"));
            let removed = self.table.remove(&key);
            assert_eq!(
                removed,
                Some(id),
                "node {id:?} missing from the strash table"
            );
        }
        let obj = self.obj_mut(id);
        obj.fanin0 = None;
        obj.fanin1 = None;
    }

    /// Port of Aig_ObjDelete (aigObj.c).
    fn delete(&mut self, id: ObjId) {
        let obj = self.obj(id);
        assert!(
            !matches!(obj.kind, ObjKind::Ci | ObjKind::Co | ObjKind::Const1),
            "cannot delete terminal {id:?}"
        );
        assert_eq!(obj.refs, 0, "deleting referenced object {id:?}");
        match obj.kind {
            ObjKind::Buf => {
                self.num_bufs -= 1;
                if self.fanouts.is_some() {
                    remove_last_occurrence(&mut self.bufs, id);
                }
            }
            ObjKind::And => self.num_ands -= 1,
            ObjKind::Ci | ObjKind::Co | ObjKind::Const1 => unreachable!(),
        }
        self.objs[id.index()] = None;
    }

    /// Port of Aig_ObjDelete_rec (aigObj.c).
    fn delete_rec(&mut self, id: ObjId, free_top: bool) {
        match self.kind(id) {
            ObjKind::Const1 | ObjKind::Ci => return,
            ObjKind::Co => panic!("Aig_ObjDelete_rec reached CO {id:?}"),
            ObjKind::Buf | ObjKind::And => {}
        }
        let fanin0 = self.obj(id).fanin0.map(Signal::id);
        let fanin1 = self.obj(id).fanin1.map(Signal::id);
        self.disconnect(id);
        if free_top {
            self.delete(id);
        }
        for fanin in [fanin0, fanin1].into_iter().flatten() {
            if self.exists(fanin) && self.refs(fanin) == 0 {
                self.delete_rec(fanin, true);
            }
        }
    }

    /// Port of Aig_TableLookup (aigTable.c) on the ghost node `Aig_ObjCreateGhost(p0, p1)`.
    fn table_lookup(&self, p0: Signal, p1: Signal) -> Option<ObjId> {
        let (f0, f1) = ghost_order(p0, p1);
        if self.refs(f0.id()) == 0 || self.refs(f1.id()) == 0 {
            return None;
        }
        self.table.get(&(f0, f1)).copied()
    }

    /// `Aig_TableLookup(p, Aig_ObjCreateGhost(p, p0, p1, AIG_OBJ_AND))`.
    pub(crate) fn lookup_ghost(&self, p0: Signal, p1: Signal) -> Option<ObjId> {
        assert!(
            p0.id() != ObjId::CONST1 && p1.id() != ObjId::CONST1 && p0.id() != p1.id(),
            "invalid ghost fanins {p0:?}, {p1:?}"
        );
        self.table_lookup(p0, p1)
    }

    /// Port of Aig_TableLookupTwo (aigTable.c).
    pub(crate) fn lookup_two(&self, p0: Signal, p1: Signal) -> Option<Signal> {
        if let Some(trivial) = trivial_and(p0, p1) {
            return Some(trivial);
        }
        self.table_lookup(p0, p1).map(|id| Signal::new(id, false))
    }

    /// Port of Aig_And (aigOper.c) with `fAddStrash` and `fCatchExor` off.
    pub(crate) fn and(&mut self, p0: Signal, p1: Signal) -> Signal {
        if let Some(trivial) = trivial_and(p0, p1) {
            return trivial;
        }
        if let Some(found) = self.table_lookup(p0, p1) {
            return Signal::new(found, false);
        }
        let (f0, f1) = ghost_order(p0, p1);
        let id = self.fetch(ObjKind::And);
        self.num_ands += 1;
        self.connect(id, Some(f0), Some(f1));
        Signal::new(id, false)
    }

    /// Port of Aig_ObjReal_rec (aigUtil.c).
    pub(crate) fn obj_real(&self, signal: Signal) -> Signal {
        let mut current = signal;
        while self.is_buf(current.id()) {
            current = self
                .child0(current.id())
                .not_cond(current.is_complemented());
        }
        current
    }

    /// Port of Aig_ObjPatchFanin0 (aigObj.c).
    fn patch_fanin0(&mut self, co: ObjId, new_fanin: Signal) {
        assert_eq!(self.kind(co), ObjKind::Co, "patching a non-CO {co:?}");
        let old = self.fanin0(co);
        if let Some(fanouts) = self.fanouts.as_mut() {
            fanouts.remove(old, co, 0);
        }
        self.dec_refs(old);
        self.obj_mut(co).fanin0 = Some(new_fanin);
        let level = self.level_new(co);
        let phase = self.phase_real(new_fanin);
        {
            let obj = self.obj_mut(co);
            obj.level = level;
            obj.phase = phase;
        }
        if let Some(fanouts) = self.fanouts.as_mut() {
            fanouts.add(new_fanin.id(), co, 0);
        }
        self.inc_refs(new_fanin.id());
        if !matches!(self.kind(old), ObjKind::Ci | ObjKind::Const1) && self.refs(old) == 0 {
            self.delete_rec(old, true);
        }
    }

    /// Port of Aig_NodeFixBufferFanins (aigObj.c).
    fn fix_buffer_fanins(&mut self, id: ObjId, update_level: bool) {
        if self.kind(id) == ObjKind::Co {
            assert!(
                self.is_buf(self.fanin0(id)),
                "CO {id:?} is not driven by a buffer"
            );
            let real = self.obj_real(self.child0(id));
            self.patch_fanin0(id, real);
            return;
        }
        assert!(self.is_node(id), "buffer fanout {id:?} is not a node");
        assert!(self.is_buf(self.fanin0(id)) || self.is_buf(self.fanin1(id)));
        let real0 = self.obj_real(self.child0(id));
        let real1 = self.obj_real(self.child1(id));
        let result = self.and(real0, real1);
        self.replace(id, result, update_level);
    }

    /// Port of Aig_ManPropagateBuffers (aigObj.c).
    fn propagate_buffers(&mut self, update_level: bool) {
        let mut steps = 0usize;
        while let Some(&last) = self.bufs.last() {
            let mut id = last;
            while self.is_buf(id) {
                id = self
                    .fanouts
                    .as_ref()
                    .expect("buffer propagation needs fanouts")
                    .first(id)
                    .unwrap_or_else(|| panic!("buffer {id:?} has no fanout"));
            }
            self.fix_buffer_fanins(id, update_level);
            steps += 1;
            assert!(steps <= 1_000_000, "cycle while propagating buffers");
        }
    }

    /// Port of Aig_ObjReplace (aigObj.c).
    pub(crate) fn replace(&mut self, old: ObjId, new: Signal, update_level: bool) {
        let new_r = new.id();
        assert!(
            !matches!(self.kind(old), ObjKind::Ci | ObjKind::Co),
            "replacing terminal {old:?}"
        );
        assert!(
            !matches!(self.kind(new_r), ObjKind::Buf | ObjKind::Co),
            "replacement {new_r:?} is a buffer or CO"
        );
        assert_ne!(old, new_r, "replacing {old:?} by itself");
        let new_fanins = (self.obj(new_r).fanin0, self.obj(new_r).fanin1);
        assert!(
            new_fanins.0.map(Signal::id) != Some(old) && new_fanins.1.map(Signal::id) != Some(old),
            "Aig_ObjReplace(): replacement of {old:?} uses it as a fanin"
        );
        self.inc_refs(new_r);
        self.delete_rec(old, false);
        self.dec_refs(new_r);
        match self.kind(old) {
            ObjKind::And => self.num_ands -= 1,
            ObjKind::Buf => self.num_bufs -= 1,
            other => panic!("replacing object of kind {other:?}"),
        }
        if new.is_complemented() || self.refs(new_r) > 0 || !self.is_node(new_r) {
            self.obj_mut(old).kind = ObjKind::Buf;
            self.connect(old, Some(new), None);
            self.num_bufs += 1;
        } else {
            let fanin0 = self.obj(new_r).fanin0;
            let fanin1 = self.obj(new_r).fanin1;
            let level_old = self.level(old);
            self.obj_mut(old).kind = ObjKind::And;
            self.disconnect(new_r);
            self.connect(old, fanin0, fanin1);
            self.delete(new_r);
            self.num_ands += 1;
            if self.fanouts.is_some() {
                self.set_level(old, level_old);
                self.update_level(old);
            }
            if update_level {
                self.clear_reverse_level(old);
                self.update_reverse_level(old);
            }
        }
        if self.fanouts.is_some() && self.is_buf(old) {
            self.bufs.push(old);
            self.propagate_buffers(update_level);
        }
    }

    /// Port of Aig_ManFanoutStart (aigFanout.c).
    pub(crate) fn fanout_start(&mut self) {
        assert_eq!(self.num_bufs, 0, "fanouts started with buffers present");
        assert!(self.fanouts.is_none(), "fanouts already started");
        let mut fanouts = Fanouts::default();
        for (index, obj) in self.objs.iter().enumerate() {
            let Some(obj) = obj else { continue };
            let id = ObjId::from_index(index);
            if let Some(fanin0) = obj.fanin0 {
                fanouts.add(fanin0.id(), id, 0);
            }
            if let Some(fanin1) = obj.fanin1 {
                fanouts.add(fanin1.id(), id, 1);
            }
        }
        self.fanouts = Some(fanouts);
    }

    /// Port of Aig_ManFanoutStop (aigFanout.c).
    pub(crate) fn fanout_stop(&mut self) {
        assert!(self.fanouts.take().is_some(), "fanouts were not started");
    }

    /// Fanout ids of `id` in ABC's list order (`Aig_ObjForEachFanout`).
    fn fanouts_of(&self, id: ObjId) -> Vec<ObjId> {
        let fanouts = self
            .fanouts
            .as_ref()
            .expect("fanouts not started")
            .collect(id);
        debug_assert_eq!(fanouts.len(), self.refs(id) as usize);
        fanouts
    }

    /// Port of Aig_ManLevels (aigUtil.c).
    pub(crate) fn max_co_level(&self) -> u32 {
        self.cos
            .iter()
            .map(|&co| self.level(self.fanin0(co)))
            .max()
            .unwrap_or(0)
    }
}

/// Trivial cases shared by Aig_And and Aig_TableLookupTwo.
fn trivial_and(p0: Signal, p1: Signal) -> Option<Signal> {
    if p0 == p1 {
        return Some(p0);
    }
    if p0 == !p1 {
        return Some(Signal::CONST0);
    }
    if p0.id() == ObjId::CONST1 {
        return Some(if p0 == Signal::CONST1 {
            p1
        } else {
            Signal::CONST0
        });
    }
    if p1.id() == ObjId::CONST1 {
        return Some(if p1 == Signal::CONST1 {
            p0
        } else {
            Signal::CONST0
        });
    }
    None
}

/// Fanin order of Aig_ObjCreateGhost: the smaller id becomes fanin0.
fn ghost_order(p0: Signal, p1: Signal) -> (Signal, Signal) {
    if p0.id() < p1.id() {
        (p0, p1)
    } else {
        (p1, p0)
    }
}

/// Port of Vec_PtrRemove (vecPtr.h): removes the last occurrence and keeps the order.
pub(crate) fn remove_last_occurrence<T: PartialEq + std::fmt::Debug>(items: &mut Vec<T>, item: T) {
    let position = items
        .iter()
        .rposition(|entry| *entry == item)
        .unwrap_or_else(|| panic!("{item:?} not found for removal"));
    items.remove(position);
}
