//! Fanout lists of ABC's aigFanout.c: per object a circular doubly linked list over fanout edges,
//! new fanouts appended at the tail, removal keeping the order of the others.

use std::num::NonZeroU32;

use super::ObjId;

/// Edge `2 * fanout + fanin index`; never zero because the constant node has no fanins.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct FanoutEdge(NonZeroU32);

impl FanoutEdge {
    fn new(fanout: ObjId, which: u32) -> FanoutEdge {
        assert!(which < 2 && fanout.raw() > 0, "invalid fanout edge");
        FanoutEdge(NonZeroU32::new(fanout.raw() * 2 + which).expect("non-zero edge"))
    }

    fn fanout(self) -> ObjId {
        ObjId::from_index((self.0.get() >> 1) as usize)
    }

    fn index(self) -> usize {
        self.0.get() as usize
    }
}

#[derive(Debug, Default)]
pub(super) struct Fanouts {
    first: Vec<Option<FanoutEdge>>,
    prev: Vec<Option<FanoutEdge>>,
    next: Vec<Option<FanoutEdge>>,
}

impl Fanouts {
    fn reserve(&mut self, obj: ObjId, edge: FanoutEdge) {
        if self.first.len() <= obj.index() {
            self.first.resize(obj.index() + 1, None);
        }
        if self.prev.len() <= edge.index() {
            self.prev.resize(edge.index() + 1, None);
            self.next.resize(edge.index() + 1, None);
        }
    }

    /// Port of Aig_ObjAddFanout (aigFanout.c).
    pub(super) fn add(&mut self, obj: ObjId, fanout: ObjId, which: u32) {
        let edge = FanoutEdge::new(fanout, which);
        self.reserve(obj, edge);
        match self.first[obj.index()] {
            None => {
                self.first[obj.index()] = Some(edge);
                self.prev[edge.index()] = Some(edge);
                self.next[edge.index()] = Some(edge);
            }
            Some(first) => {
                let last = self.prev[first.index()].expect("broken fanout list");
                assert_eq!(self.next[last.index()], Some(first), "broken fanout list");
                self.prev[edge.index()] = Some(last);
                self.next[edge.index()] = Some(first);
                self.prev[first.index()] = Some(edge);
                self.next[last.index()] = Some(edge);
            }
        }
    }

    /// Port of Aig_ObjRemoveFanout (aigFanout.c).
    pub(super) fn remove(&mut self, obj: ObjId, fanout: ObjId, which: u32) {
        let edge = FanoutEdge::new(fanout, which);
        let prev = self.prev[edge.index()].expect("fanout edge not linked");
        let next = self.next[edge.index()].expect("fanout edge not linked");
        assert_eq!(self.prev[next.index()], Some(edge), "broken fanout list");
        assert_eq!(self.next[prev.index()], Some(edge), "broken fanout list");
        let first = self.first[obj.index()].expect("object has no fanouts");
        if first == edge {
            if next == edge {
                self.first[obj.index()] = None;
                self.prev[edge.index()] = None;
                self.next[edge.index()] = None;
                return;
            }
            self.first[obj.index()] = Some(next);
        }
        self.prev[next.index()] = Some(prev);
        self.next[prev.index()] = Some(next);
        self.prev[edge.index()] = None;
        self.next[edge.index()] = None;
    }

    /// Port of Aig_ObjFanout0 (aig.h).
    pub(super) fn first(&self, obj: ObjId) -> Option<ObjId> {
        self.first
            .get(obj.index())
            .copied()
            .flatten()
            .map(FanoutEdge::fanout)
    }

    /// Fanouts in list order, starting at the first one.
    pub(super) fn collect(&self, obj: ObjId) -> Vec<ObjId> {
        let mut result = Vec::new();
        let Some(first) = self.first.get(obj.index()).copied().flatten() else {
            return result;
        };
        let mut edge = first;
        loop {
            result.push(edge.fanout());
            edge = self.next[edge.index()].expect("broken fanout list");
            if edge == first {
                return result;
            }
        }
    }
}
