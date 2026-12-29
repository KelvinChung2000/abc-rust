//! The Sfm network: PIs first, POs last, nodes in between (ABC's `opt/sfm/sfmNtk.c`).
//!
//! Nodes need not be in topological order when boxes are present; levels are still
//! computed in id order, as ABC does.

use crate::opt::sfm::cnf::{NodeCnf, truth_to_cnf};
use crate::truth::{is_const0, is_const1, word_count};

/// Index of an object in the Sfm network.
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ObjId(u32);

impl ObjId {
    pub fn index(self) -> usize {
        self.0 as usize
    }

    pub fn from_index(index: usize) -> ObjId {
        ObjId(u32::try_from(index).expect("Sfm object index exceeds u32"))
    }
}

/// One object as handed to [`Network::new`].
#[derive(Clone, Debug)]
pub struct ObjSpec {
    pub fanins: Vec<ObjId>,
    /// Persistent: never resubstituted (ABC's `vFixed`).
    pub fixed: bool,
    /// Transparent: adds no logic level (ABC's `vEmpty`).
    pub empty: bool,
    /// Function over `fanins`, [`word_count`]`(fanins.len())` words.
    pub truth: Vec<u64>,
}

#[derive(Debug)]
pub struct Network {
    pi_count: usize,
    po_count: usize,
    fanins: Vec<Vec<ObjId>>,
    fanouts: Vec<Vec<ObjId>>,
    fixed: Vec<bool>,
    empty: Vec<bool>,
    truths: Vec<Vec<u64>>,
    levels: Vec<i32>,
    levels_r: Vec<i32>,
    cnfs: Vec<NodeCnf>,
}

/// Generation-stamped visit marks (ABC's `vTravIds` with `nTravIds`).
#[derive(Debug)]
pub struct Stamps {
    marks: Vec<u32>,
    current: u32,
}

impl Stamps {
    pub fn new(len: usize) -> Stamps {
        Stamps {
            marks: vec![0; len],
            current: 0,
        }
    }

    pub fn advance(&mut self) {
        self.current += 1;
    }

    pub fn mark(&mut self, id: ObjId) {
        self.marks[id.index()] = self.current;
    }

    pub fn is_current(&self, id: ObjId) -> bool {
        self.marks[id.index()] == self.current
    }
}

/// The Sfm objects of one box (its input COs, then its output CIs) for [`Network::dfs`].
#[derive(Clone, Debug, Default)]
pub struct BoxGroup {
    pub objs: Vec<ObjId>,
}

impl Network {
    /// Port of Sfm_NtkConstruct (sfmNtk.c), including Sfm_CheckConsistency,
    /// Sfm_CreateFanout, Sfm_CreateLevel, Sfm_CreateLevelR and Sfm_CreateCnf.
    pub fn new(objs: Vec<ObjSpec>, pi_count: usize, po_count: usize) -> Network {
        let n_objs = objs.len();
        assert!(
            pi_count + po_count <= n_objs,
            "Sfm network has more terminals than objects"
        );
        for (i, obj) in objs.iter().enumerate() {
            if i < pi_count {
                assert!(
                    obj.fanins.is_empty() && !obj.fixed,
                    "Sfm PI {i} has fanins or is fixed"
                );
            }
            for fanin in &obj.fanins {
                assert!(
                    fanin.index() + po_count < n_objs,
                    "Sfm object {i} has PO {fanin:?} as a fanin"
                );
            }
            if i + po_count >= n_objs {
                assert!(
                    obj.fanins.len() == 1 && !obj.fixed,
                    "Sfm PO {i} must have one fanin and not be fixed"
                );
            }
        }
        let mut fanouts = vec![Vec::new(); n_objs];
        for (i, obj) in objs.iter().enumerate() {
            for fanin in &obj.fanins {
                fanouts[fanin.index()].push(ObjId::from_index(i));
            }
        }
        let mut fanins = Vec::with_capacity(n_objs);
        let mut fixed = Vec::with_capacity(n_objs);
        let mut empty = Vec::with_capacity(n_objs);
        let mut truths = Vec::with_capacity(n_objs);
        for obj in objs {
            fanins.push(obj.fanins);
            fixed.push(obj.fixed);
            empty.push(obj.empty);
            truths.push(obj.truth);
        }
        let mut levels = vec![0; n_objs];
        for i in 0..n_objs {
            let max = fanins[i]
                .iter()
                .map(|f| levels[f.index()])
                .max()
                .unwrap_or(0);
            levels[i] = max + i32::from(!empty[i]);
        }
        let mut levels_r = vec![0; n_objs];
        for i in (0..n_objs).rev() {
            let max = fanouts[i]
                .iter()
                .map(|f| levels_r[f.index()])
                .max()
                .unwrap_or(0);
            levels_r[i] = max + i32::from(!empty[i]);
        }
        let mut ntk = Network {
            pi_count,
            po_count,
            fanins,
            fanouts,
            fixed,
            empty,
            truths,
            levels,
            levels_r,
            cnfs: vec![NodeCnf::default(); n_objs],
        };
        for i in pi_count..n_objs - po_count {
            let id = ObjId::from_index(i);
            ntk.cnfs[i] = truth_to_cnf(&ntk.truths[i], ntk.fanin_count(id));
        }
        ntk
    }

    pub fn obj_count(&self) -> usize {
        self.fanins.len()
    }

    pub fn is_pi(&self, id: ObjId) -> bool {
        id.index() < self.pi_count
    }

    pub fn is_po(&self, id: ObjId) -> bool {
        id.index() + self.po_count >= self.obj_count()
    }

    pub fn is_node(&self, id: ObjId) -> bool {
        !self.is_pi(id) && !self.is_po(id)
    }

    pub fn nodes(&self) -> impl Iterator<Item = ObjId> + use<> {
        (self.pi_count..self.obj_count() - self.po_count).map(ObjId::from_index)
    }

    pub fn pos(&self) -> impl Iterator<Item = ObjId> + use<> {
        (self.obj_count() - self.po_count..self.obj_count()).map(ObjId::from_index)
    }

    pub fn is_fixed(&self, id: ObjId) -> bool {
        self.fixed[id.index()]
    }

    fn adds_level(&self, id: ObjId) -> bool {
        !self.empty[id.index()]
    }

    pub fn fanins(&self, id: ObjId) -> &[ObjId] {
        &self.fanins[id.index()]
    }

    pub fn fanouts(&self, id: ObjId) -> &[ObjId] {
        &self.fanouts[id.index()]
    }

    pub fn fanin_count(&self, id: ObjId) -> usize {
        self.fanins[id.index()].len()
    }

    pub fn fanout_count(&self, id: ObjId) -> usize {
        self.fanouts[id.index()].len()
    }

    pub fn level(&self, id: ObjId) -> i32 {
        self.levels[id.index()]
    }

    pub fn level_r(&self, id: ObjId) -> i32 {
        self.levels_r[id.index()]
    }

    pub fn max_level(&self) -> i32 {
        self.levels.iter().copied().max().unwrap_or(0)
    }

    pub fn cnf(&self, id: ObjId) -> &NodeCnf {
        &self.cnfs[id.index()]
    }

    /// Port of Sfm_NodeReadTruth (sfmNtk.c).
    pub fn truth(&self, id: ObjId) -> &[u64] {
        &self.truths[id.index()]
    }

    /// Port of Sfm_NodeReadUsed (sfmNtk.c).
    pub fn is_used(&self, id: ObjId) -> bool {
        self.fanin_count(id) > 0 || self.fanout_count(id) > 0
    }

    /// Port of Sfm_NtkRemoveFanin (sfmNtk.c) without box limits.
    fn remove_fanin(&mut self, node: ObjId, fanin: ObjId) {
        assert!(
            self.is_node(node) && !self.is_po(fanin),
            "bad fanin removal"
        );
        remove_first(&mut self.fanins[node.index()], fanin);
        remove_first(&mut self.fanouts[fanin.index()], node);
    }

    /// Port of Sfm_NtkAddFanin (sfmNtk.c) without box limits.
    fn add_fanin(&mut self, node: ObjId, fanin: ObjId) {
        assert!(
            self.is_node(node) && !self.is_po(fanin),
            "bad fanin addition"
        );
        assert!(
            !self.fanins[node.index()].contains(&fanin),
            "{fanin:?} is already a fanin of {node:?}"
        );
        assert!(
            !self.fanouts[fanin.index()].contains(&node),
            "{node:?} is already a fanout of {fanin:?}"
        );
        self.fanins[node.index()].push(fanin);
        self.fanouts[fanin.index()].push(node);
    }

    /// Port of Sfm_NtkDeleteObj_rec (sfmNtk.c): removes the MFFC that lost its last fanout.
    fn delete_obj_rec(&mut self, node: ObjId) {
        if self.fanout_count(node) > 0 || self.is_pi(node) || self.is_fixed(node) {
            return;
        }
        assert!(self.is_node(node), "only nodes are deleted");
        let fanins = self.fanins[node.index()].clone();
        for fanin in fanins {
            remove_first(&mut self.fanouts[fanin.index()], node);
            self.delete_obj_rec(fanin);
        }
        self.fanins[node.index()].clear();
        // ABC zeroes only the one-word slot; the CNF is left stale since the node is gone.
        let first = &mut self.truths[node.index()];
        first.truncate(1);
        first[0] = 0;
    }

    /// Port of Sfm_NtkUpdateLevel_rec (sfmNtk.c).
    fn update_level_rec(&mut self, node: ObjId) {
        let max = self
            .fanins(node)
            .iter()
            .map(|&f| self.level(f))
            .max()
            .unwrap_or(0);
        let new = max + i32::from(self.adds_level(node));
        if new == self.level(node) {
            return;
        }
        self.levels[node.index()] = new;
        for k in 0..self.fanout_count(node) {
            let fanout = self.fanouts[node.index()][k];
            self.update_level_rec(fanout);
        }
    }

    /// Port of Sfm_NtkUpdateLevelR_rec (sfmNtk.c).
    fn update_level_r_rec(&mut self, node: ObjId) {
        let max = self
            .fanouts(node)
            .iter()
            .map(|&f| self.level_r(f))
            .max()
            .unwrap_or(0);
        let new = max + i32::from(self.adds_level(node));
        if new == self.level_r(node) {
            return;
        }
        self.levels_r[node.index()] = new;
        for k in 0..self.fanin_count(node) {
            let fanin = self.fanins[node.index()][k];
            self.update_level_r_rec(fanin);
        }
    }

    /// Port of Sfm_NtkUpdate (sfmNtk.c): replaces fanin `f` of `node` by `new_fanin` (or
    /// drops it), installs `truth` over the resulting fanins and refreshes levels and CNF.
    pub fn update(&mut self, node: ObjId, f: usize, new_fanin: Option<ObjId>, truth: &[u64]) {
        let mut old_fanin = self.fanins(node)[f];
        let n_words = word_count(self.fanin_count(node) - usize::from(new_fanin.is_none()));
        assert!(self.is_node(node), "only nodes are updated");
        assert!(
            Some(old_fanin) != new_fanin,
            "a fanin cannot replace itself"
        );
        assert!(
            self.fanin_count(node) <= super::SFM_FANIN_MAX,
            "too many fanins"
        );
        let truth = &truth[..n_words];
        if is_const0(truth) || is_const1(truth) {
            let fanins = self.fanins[node.index()].clone();
            for &fanin in &fanins {
                remove_first(&mut self.fanouts[fanin.index()], node);
                self.delete_obj_rec(fanin);
            }
            // ABC's loop variable leaves the last fanin behind for the reverse-level update.
            old_fanin = *fanins.last().expect("the node had fanin f");
            self.fanins[node.index()].clear();
        } else {
            self.remove_fanin(node, old_fanin);
            if let Some(new) = new_fanin {
                self.add_fanin(node, new);
            }
            self.delete_obj_rec(old_fanin);
        }
        self.update_level_rec(node);
        if let Some(new) = new_fanin {
            self.update_level_r_rec(new);
        }
        if self.fanout_count(old_fanin) > 0 {
            self.update_level_r_rec(old_fanin);
        }
        self.truths[node.index()] = truth.to_vec();
        self.cnfs[node.index()] = truth_to_cnf(truth, self.fanin_count(node));
    }

    /// Replaces fanin `f` of `node` by zero, one, or multiple `new_fanins`, installs
    /// `truth` over the resulting fanins and refreshes levels and CNF.
    pub fn update_multi(&mut self, node: ObjId, f: usize, new_fanins: &[ObjId], truth: &[u64]) {
        let mut old_fanin = self.fanins(node)[f];
        let new_arity = self.fanin_count(node) - 1 + new_fanins.len();
        let n_words = word_count(new_arity);
        assert!(self.is_node(node), "only nodes are updated");
        assert!(new_arity <= super::SFM_FANIN_MAX, "too many fanins");
        assert!(
            !new_fanins.contains(&old_fanin),
            "a fanin cannot replace itself"
        );
        let truth = &truth[..n_words];
        if is_const0(truth) || is_const1(truth) {
            let fanins = self.fanins[node.index()].clone();
            for &fanin in &fanins {
                remove_first(&mut self.fanouts[fanin.index()], node);
                self.delete_obj_rec(fanin);
            }
            old_fanin = *fanins.last().expect("the node had fanin f");
            self.fanins[node.index()].clear();
        } else {
            self.remove_fanin(node, old_fanin);
            for &new in new_fanins {
                self.add_fanin(node, new);
            }
            self.delete_obj_rec(old_fanin);
        }
        self.update_level_rec(node);
        for &new in new_fanins {
            self.update_level_r_rec(new);
        }
        if self.fanout_count(old_fanin) > 0 {
            self.update_level_r_rec(old_fanin);
        }
        self.truths[node.index()] = truth.to_vec();
        self.cnfs[node.index()] = truth_to_cnf(truth, self.fanin_count(node));
    }

    /// Port of Sfm_NtkDfs (sfmWin.c): objects reachable from the POs in topological order,
    /// visiting each box as one unit. Returns the order and the boxes reached, in visit
    /// order and with repeats.
    pub fn dfs(
        &self,
        groups: &[BoxGroup],
        group_of: &[Option<usize>],
        pi_box: &[Option<usize>],
        all_boxes: bool,
    ) -> (Vec<ObjId>, Vec<usize>) {
        let mut walk = Dfs {
            ntk: self,
            groups,
            group_of,
            pi_box,
            stamps: Stamps::new(self.obj_count()),
            order: Vec::with_capacity(self.obj_count()),
            boxes: Vec::new(),
        };
        walk.stamps.advance();
        if all_boxes {
            for group in groups {
                walk.visit(group.objs[0]);
            }
        }
        for po in self.pos() {
            walk.visit(self.fanins(po)[0]);
        }
        (walk.order, walk.boxes)
    }
}

/// ABC's `Vec_IntRemove`: deletes the first occurrence, keeping the order.
fn remove_first(list: &mut Vec<ObjId>, item: ObjId) {
    let pos = list
        .iter()
        .position(|&x| x == item)
        .unwrap_or_else(|| panic!("{item:?} missing from an Sfm fanin/fanout list"));
    list.remove(pos);
}

struct Dfs<'a> {
    ntk: &'a Network,
    groups: &'a [BoxGroup],
    group_of: &'a [Option<usize>],
    pi_box: &'a [Option<usize>],
    stamps: Stamps,
    order: Vec<ObjId>,
    boxes: Vec<usize>,
}

impl Dfs<'_> {
    /// Port of Sfm_NtkDfsVisitGroup (sfmWin.c). ABC does not check whether the group was
    /// visited before, so a box reached through several black-box PIs is emitted again.
    fn visit_group(&mut self, group: usize) {
        let objs = &self.groups[group].objs;
        for &obj in objs {
            assert!(
                self.ntk.is_node(obj),
                "box object {obj:?} must be an Sfm node"
            );
            self.stamps.mark(obj);
        }
        for &obj in objs {
            for &fanin in self.ntk.fanins(obj) {
                self.visit(fanin);
            }
        }
        self.order.extend_from_slice(objs);
        self.boxes.push(group);
    }

    /// Port of Sfm_NtkDfs_rec (sfmWin.c).
    fn visit(&mut self, node: ObjId) {
        if self.stamps.is_current(node) {
            return;
        }
        if let Some(group) = self.group_of[node.index()] {
            self.visit_group(group);
            return;
        }
        if self.ntk.is_pi(node) {
            if let Some(&Some(group)) = self.pi_box.get(node.index()) {
                self.stamps.mark(node);
                self.visit_group(group);
            }
            return;
        }
        self.stamps.mark(node);
        for &fanin in self.ntk.fanins(node) {
            self.visit(fanin);
        }
        self.order.push(node);
    }
}

/// Three-input nodes over 6 PIs, few enough minterms for the patterns to cover them all.
#[cfg(test)]
pub fn random_network(seed: u32) -> Network {
    const INPUTS: usize = 6;
    const NODES: usize = 40;
    let mut random = crate::aig::random::Random::reset();
    for _ in 0..seed {
        random.next_u32();
    }
    let mut below = |n: usize| random.next_u32() as usize % n;
    let mut objs = vec![
        ObjSpec {
            fanins: Vec::new(),
            fixed: false,
            empty: false,
            truth: vec![0],
        };
        INPUTS
    ];
    for _ in 0..NODES {
        let mut fanins = Vec::new();
        while fanins.len() < 3 {
            let fanin = ObjId::from_index(below(objs.len()));
            if !fanins.contains(&fanin) {
                fanins.push(fanin);
            }
        }
        let byte = 1 + below(254) as u64;
        objs.push(ObjSpec {
            fanins,
            fixed: false,
            empty: false,
            truth: vec![byte * 0x0101_0101_0101_0101],
        });
    }
    let undriven: Vec<ObjId> = (INPUTS..objs.len())
        .map(ObjId::from_index)
        .filter(|id| !objs.iter().any(|o| o.fanins.contains(id)))
        .collect();
    let outputs = undriven.len();
    objs.extend(undriven.into_iter().map(|driver| ObjSpec {
        fanins: vec![driver],
        fixed: false,
        empty: false,
        truth: vec![0xAAAA_AAAA_AAAA_AAAA],
    }));
    Network::new(objs, INPUTS, outputs)
}
