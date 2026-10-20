//! Incremental level maintenance of ABC's aigTiming.c.

use super::{ObjId, ObjKind, StrashAig};

/// Reverse levels counted from the COs (`vLevelR`) and the level budget (`nLevelMax`).
#[derive(Debug)]
pub(super) struct ReverseLevels {
    level_max: i32,
    levels: Vec<i32>,
}

impl ReverseLevels {
    /// Port of Aig_ObjReverseLevel (aigTiming.c).
    fn get(&mut self, id: ObjId) -> i32 {
        if self.levels.len() <= id.index() {
            self.levels.resize(id.index() + 1, 0);
        }
        self.levels[id.index()]
    }

    /// Port of Aig_ObjSetReverseLevel (aigTiming.c).
    fn set(&mut self, id: ObjId, level: i32) {
        if self.levels.len() <= id.index() {
            self.levels.resize(id.index() + 1, 0);
        }
        self.levels[id.index()] = level;
    }
}

fn push_bucket(buckets: &mut Vec<Vec<ObjId>>, level: usize, id: ObjId) {
    if buckets.len() <= level {
        buckets.resize_with(level + 1, Vec::new);
    }
    buckets[level].push(id);
}

impl StrashAig {
    fn reverse_levels_mut(&mut self) -> &mut ReverseLevels {
        self.reverse_levels
            .as_mut()
            .expect("reverse levels not started")
    }

    pub(crate) fn has_reverse_levels(&self) -> bool {
        self.reverse_levels.is_some()
    }

    /// Port of Aig_ObjReverseLevelNew (aigTiming.c).
    fn reverse_level_new(&self, id: ObjId) -> i32 {
        let reverse = self
            .reverse_levels
            .as_ref()
            .expect("reverse levels not started");
        let level = self
            .fanouts_of(id)
            .into_iter()
            .map(|fanout| reverse.levels.get(fanout.index()).copied().unwrap_or(0))
            .max()
            .unwrap_or(0);
        level + 1
    }

    /// Port of Aig_ObjRequiredLevel (aigTiming.c).
    pub(crate) fn required_level(&mut self, id: ObjId) -> i32 {
        let reverse = self.reverse_levels_mut();
        reverse.level_max + 1 - reverse.get(id)
    }

    /// Port of Aig_ObjClearReverseLevel (aigTiming.c).
    pub(super) fn clear_reverse_level(&mut self, id: ObjId) {
        self.reverse_levels_mut().set(id, 0);
    }

    /// Port of Aig_ManDfsReverse_rec (aigDfs.c).
    fn dfs_reverse_rec(&mut self, id: ObjId, order: &mut Vec<ObjId>) {
        if self.is_trav_id_current(id) {
            return;
        }
        assert!(matches!(self.kind(id), ObjKind::And | ObjKind::Buf));
        for fanout in self.fanouts_of(id) {
            self.dfs_reverse_rec(fanout, order);
        }
        assert!(!self.is_trav_id_current(id), "combinational loop at {id:?}");
        self.set_trav_id_current(id);
        order.push(id);
    }

    /// Port of Aig_ManDfsReverse (aigDfs.c).
    fn dfs_reverse(&mut self) -> Vec<ObjId> {
        self.increment_trav_id();
        for co in self.cos.clone() {
            self.set_trav_id_current(co);
        }
        let mut order = Vec::with_capacity(self.num_nodes());
        for index in 0..self.num_ids() {
            let id = ObjId::from_index(index);
            if self.exists(id) && matches!(self.kind(id), ObjKind::And | ObjKind::Buf) {
                self.dfs_reverse_rec(id, &mut order);
            }
        }
        order
    }

    /// Port of Aig_ManStartReverseLevels (aigTiming.c) with `nMaxLevelIncrease = 0`.
    pub(crate) fn start_reverse_levels(&mut self) {
        assert!(self.fanouts.is_some(), "reverse levels need fanouts");
        assert!(
            self.reverse_levels.is_none(),
            "reverse levels already started"
        );
        let level_max = i32::try_from(self.max_co_level()).expect("level fits i32");
        self.reverse_levels = Some(ReverseLevels {
            level_max,
            levels: vec![0; self.num_ids()],
        });
        for id in self.dfs_reverse() {
            assert!(!self.mark_a(id));
            let level = self.reverse_level_new(id);
            self.reverse_levels_mut().set(id, level);
        }
    }

    /// Port of Aig_ManStopReverseLevels (aigTiming.c).
    pub(crate) fn stop_reverse_levels(&mut self) {
        assert!(
            self.reverse_levels.take().is_some(),
            "reverse levels were not started"
        );
    }

    /// Port of Aig_ManUpdateLevel (aigTiming.c).
    pub(super) fn update_level(&mut self, new: ObjId) {
        assert!(self.is_node(new));
        let level_old = self.level(new);
        if level_old == self.level_new(new) {
            return;
        }
        let mut buckets = std::mem::take(&mut self.level_buckets);
        buckets.iter_mut().for_each(Vec::clear);
        push_bucket(&mut buckets, level_old as usize, new);
        self.set_mark_a(new, true);
        let mut lev = level_old as usize;
        while lev < buckets.len() {
            let mut k = 0;
            while k < buckets[lev].len() {
                let temp = buckets[lev][k];
                k += 1;
                self.set_mark_a(temp, false);
                assert_eq!(self.level(temp) as usize, lev, "stale level bucket");
                let level = self.level_new(temp);
                self.set_level(temp, level);
                if level as usize == lev {
                    continue;
                }
                for fanout in self.fanouts_of(temp) {
                    if self.is_node(fanout) && !self.mark_a(fanout) {
                        assert!(self.level(fanout) as usize >= lev);
                        push_bucket(&mut buckets, self.level(fanout) as usize, fanout);
                        self.set_mark_a(fanout, true);
                    }
                }
            }
            lev += 1;
        }
        self.level_buckets = buckets;
    }

    /// Port of Aig_ManUpdateReverseLevel (aigTiming.c).
    pub(super) fn update_reverse_level(&mut self, new: ObjId) {
        assert!(self.is_node(new));
        let num_ids = self.num_ids();
        {
            let reverse = self.reverse_levels_mut();
            if reverse.levels.len() < num_ids {
                reverse.levels.resize(num_ids, 0);
            }
        }
        let level_old = self.reverse_levels_mut().get(new);
        if level_old == self.reverse_level_new(new) {
            return;
        }
        let mut buckets = std::mem::take(&mut self.level_buckets);
        buckets.iter_mut().for_each(Vec::clear);
        push_bucket(&mut buckets, level_old as usize, new);
        self.set_mark_a(new, true);
        let mut lev = level_old as usize;
        while lev < buckets.len() {
            let mut k = 0;
            while k < buckets[lev].len() {
                let temp = buckets[lev][k];
                k += 1;
                self.set_mark_a(temp, false);
                assert_eq!(
                    self.reverse_levels_mut().get(temp) as usize,
                    lev,
                    "stale reverse level bucket"
                );
                let level_new = self.reverse_level_new(temp);
                if level_new as usize == lev {
                    continue;
                }
                self.reverse_levels_mut().set(temp, level_new);
                let level_req = if level_new as usize > lev {
                    level_new as usize
                } else {
                    lev + 1
                };
                for fanin in [self.fanin0(temp), self.fanin1(temp)] {
                    if self.is_node(fanin) && !self.mark_a(fanin) {
                        let lev_fanin = self.reverse_levels_mut().get(fanin) as usize;
                        assert!(lev_fanin >= lev);
                        if lev_fanin <= level_req {
                            push_bucket(&mut buckets, lev_fanin, fanin);
                            self.set_mark_a(fanin, true);
                        }
                    }
                }
            }
            lev += 1;
        }
        self.level_buckets = buckets;
    }
}
