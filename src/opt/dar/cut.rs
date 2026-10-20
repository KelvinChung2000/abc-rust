//! 4-input cut enumeration for rewriting, ABC's darCut.c.
//!
//! Cut sets live in a side table indexed by object id in place of `pObj->pData`. As in ABC, a
//! node's cut set is cleared only when that node is visited by the rewriting loop or on restart,
//! so sets of other nodes may be stale.

use super::strash::{ObjId, Signal, StrashAig};

/// `nCutsMax` of Dar_ManDefaultRwrParams.
pub(crate) const CUTS_MAX: usize = 8;

/// One 4-input cut (`Dar_Cut_t`).
#[derive(Copy, Clone, Debug)]
pub(crate) struct Cut {
    pub(crate) sign: u32,
    pub(crate) truth: u16,
    value: u16,
    pub(crate) used: bool,
    pub(crate) num_leaves: u8,
    pub(crate) leaves: [ObjId; 4],
}

impl Cut {
    const UNUSED: Cut = Cut {
        sign: 0,
        truth: 0,
        value: 0,
        used: false,
        num_leaves: 0,
        leaves: [ObjId::CONST1; 4],
    };

    pub(crate) fn leaves(&self) -> &[ObjId] {
        &self.leaves[..usize::from(self.num_leaves)]
    }
}

pub(crate) type CutSet = [Cut; CUTS_MAX];

/// `Aig_ObjCutSign`.
fn cut_sign(id: ObjId) -> u32 {
    1 << (id.raw() & 31)
}

/// Cut storage of the rewriting manager (`pMemCuts` and `vCutNodes`).
pub(crate) struct CutManager {
    sets: Vec<Option<Box<CutSet>>>,
    /// `Vec_PtrSize(vCutNodes)`; entries are never removed except on restart.
    num_cut_nodes: usize,
}

impl CutManager {
    /// Port of Dar_ManStart's cut part (darMan.c), which follows Aig_ManCleanData.
    pub(crate) fn new() -> CutManager {
        CutManager {
            sets: Vec::new(),
            num_cut_nodes: 0,
        }
    }

    pub(crate) fn num_cut_nodes(&self) -> usize {
        self.num_cut_nodes
    }

    pub(crate) fn cuts(&self, id: ObjId) -> Option<&CutSet> {
        self.sets.get(id.index()).and_then(|set| set.as_deref())
    }

    /// `Dar_ObjSetCuts(pObj, NULL)`.
    pub(crate) fn clear(&mut self, id: ObjId) {
        if let Some(set) = self.sets.get_mut(id.index()) {
            *set = None;
        }
    }

    fn set_mut(&mut self, id: ObjId) -> &mut CutSet {
        self.sets[id.index()]
            .as_deref_mut()
            .unwrap_or_else(|| panic!("node {id:?} has no cut set"))
    }

    /// Port of Dar_ObjPrepareCuts (darCut.c).
    fn prepare(&mut self, aig: &StrashAig, id: ObjId) {
        if self.sets.len() <= id.index() {
            self.sets.resize_with(id.index() + 1, || None);
        }
        assert!(self.sets[id.index()].is_none(), "{id:?} already has cuts");
        let mut set = Box::new([Cut::UNUSED; CUTS_MAX]);
        self.num_cut_nodes += 1;
        let cut = &mut set[0];
        cut.used = true;
        if id == ObjId::CONST1 {
            cut.num_leaves = 0;
            cut.sign = 0;
            cut.truth = 0xFFFF;
        } else {
            cut.num_leaves = 1;
            cut.leaves[0] = id;
            cut.sign = cut_sign(id);
            cut.truth = 0xAAAA;
        }
        cut.value = find_value(aig, cut);
        self.sets[id.index()] = Some(set);
    }

    /// Port of Dar_ManCutsRestart (darCut.c).
    pub(crate) fn restart(&mut self, aig: &StrashAig) {
        self.sets.clear();
        self.num_cut_nodes = 0;
        self.prepare(aig, ObjId::CONST1);
    }

    /// Port of Dar_ObjComputeCuts (darCut.c) with `fSkipTtMin = 0`.
    fn compute(&mut self, aig: &StrashAig, id: ObjId) {
        assert!(aig.is_node(id));
        let fanin0 = aig.obj_real(aig.child0(id));
        let fanin1 = aig.obj_real(aig.child1(id));
        let set0 = *self
            .cuts(fanin0.id())
            .unwrap_or_else(|| panic!("fanin {:?} has no cuts", fanin0.id()));
        let set1 = *self
            .cuts(fanin1.id())
            .unwrap_or_else(|| panic!("fanin {:?} has no cuts", fanin1.id()));
        self.prepare(aig, id);
        let set = self.set_mut(id);
        for cut0 in set0.iter().filter(|cut| cut.used) {
            for cut1 in set1.iter().filter(|cut| cut.used) {
                if (cut0.sign | cut1.sign).count_ones() > 4 {
                    continue;
                }
                let slot = find_free(set);
                if !merge(&mut set[slot], cut0, cut1) {
                    assert!(!set[slot].used);
                    continue;
                }
                if filter(set, slot) {
                    assert!(!set[slot].used);
                    continue;
                }
                let truth = cut_truth(
                    &set[slot],
                    cut0,
                    cut1,
                    fanin0.is_complemented(),
                    fanin1.is_complemented(),
                );
                set[slot].truth = (truth & 0xFFFF) as u16;
                if supp_minimize(&mut set[slot]) {
                    assert!(!filter(set, slot), "minimized cut is dominated");
                }
                let value = find_value(aig, &set[slot]);
                let cut = &mut set[slot];
                cut.value = value;
                if cut.value == 0 {
                    cut.used = false;
                } else if cut.num_leaves < 2 {
                    return;
                }
            }
        }
    }

    /// Port of Dar_ObjComputeCuts_rec (darCut.c).
    pub(crate) fn compute_rec(&mut self, aig: &StrashAig, id: ObjId) {
        if self.cuts(id).is_some() {
            return;
        }
        if aig.is_ci(id) {
            self.prepare(aig, id);
            return;
        }
        if aig.is_buf(id) {
            self.compute_rec(aig, aig.fanin0(id));
            return;
        }
        assert!(
            aig.is_node(id),
            "cut computation reached {id:?} of kind {:?} without prepared cuts",
            aig.kind(id)
        );
        self.compute_rec(aig, aig.fanin0(id));
        self.compute_rec(aig, aig.fanin1(id));
        self.compute(aig, id);
    }
}

/// Port of Dar_CutFindValue (darCut.c).
fn find_value(aig: &StrashAig, cut: &Cut) -> u16 {
    assert!(cut.used);
    let mut value = 0u32;
    let mut ones = 0u16;
    for &leaf in cut.leaves() {
        if !aig.exists(leaf) {
            return 0;
        }
        let refs = aig.refs(leaf);
        value += refs;
        ones += u16::from(refs == 1);
    }
    if cut.num_leaves < 2 {
        return 1001;
    }
    let mut value = value.min(1000) as u16;
    if ones > 3 {
        value = 5 - ones;
    }
    value
}

/// Port of Dar_CutFindFree (darCut.c); the evicted cut is marked unused.
fn find_free(set: &mut CutSet) -> usize {
    if let Some(free) = set.iter().position(|cut| !cut.used) {
        return free;
    }
    let pick_min = |min_leaves: u8| -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, cut) in set.iter().enumerate() {
            if cut.num_leaves < min_leaves {
                continue;
            }
            if best.is_none_or(|b| set[b].value > cut.value) {
                best = Some(i);
            }
        }
        best
    };
    let evicted = pick_min(3)
        .or_else(|| pick_min(2))
        .or_else(|| pick_min(0))
        .expect("cut set is empty");
    set[evicted].used = false;
    evicted
}

/// Port of Dar_CutCheckDominance (darCut.c): whether every leaf of `dom` is in `cut`.
fn check_dominance(dom: &Cut, cut: &Cut) -> bool {
    assert!(dom.used && cut.used);
    dom.leaves().iter().all(|leaf| cut.leaves().contains(leaf))
}

/// Port of Dar_CutFilter (darCut.c). Returns whether the cut in `slot` is dominated.
fn filter(set: &mut CutSet, slot: usize) -> bool {
    let cut = set[slot];
    assert!(cut.used);
    for i in 0..CUTS_MAX {
        if i == slot || !set[i].used {
            continue;
        }
        let temp = set[i];
        if temp.num_leaves > cut.num_leaves {
            if temp.sign & cut.sign != cut.sign {
                continue;
            }
            if check_dominance(&cut, &temp) {
                set[i].used = false;
            }
        } else {
            if temp.sign & cut.sign != temp.sign {
                continue;
            }
            if check_dominance(&temp, &cut) {
                set[slot].used = false;
                return true;
            }
        }
    }
    false
}

/// Port of Dar_CutMergeOrdered (darCut.c); requires `c0` to have at least as many leaves as `c1`.
fn merge_ordered(result: &mut Cut, c0: &Cut, c1: &Cut) -> bool {
    assert!(c0.num_leaves >= c1.num_leaves);
    if c0.num_leaves == 4 && c1.num_leaves == 4 {
        if c0.sign != c1.sign || c0.leaves != c1.leaves {
            return false;
        }
        result.leaves = c0.leaves;
        result.num_leaves = 4;
        return true;
    }
    if c0.num_leaves == 4 {
        if c0.sign & c1.sign != c1.sign {
            return false;
        }
        if !c1.leaves().iter().all(|leaf| c0.leaves().contains(leaf)) {
            return false;
        }
        result.leaves = c0.leaves;
        result.num_leaves = 4;
        return true;
    }
    let (n0, n1) = (usize::from(c0.num_leaves), usize::from(c1.num_leaves));
    let (mut i, mut k) = (0, 0);
    let mut c = 0;
    while c < 4 {
        if k == n1 {
            if i == n0 {
                result.num_leaves = c as u8;
                return true;
            }
            result.leaves[c] = c0.leaves[i];
            i += 1;
        } else if i == n0 {
            result.leaves[c] = c1.leaves[k];
            k += 1;
        } else if c0.leaves[i] < c1.leaves[k] {
            result.leaves[c] = c0.leaves[i];
            i += 1;
        } else if c0.leaves[i] > c1.leaves[k] {
            result.leaves[c] = c1.leaves[k];
            k += 1;
        } else {
            result.leaves[c] = c0.leaves[i];
            i += 1;
            k += 1;
        }
        c += 1;
    }
    if i < n0 || k < n1 {
        return false;
    }
    result.num_leaves = c as u8;
    true
}

/// Port of Dar_CutMerge (darCut.c).
fn merge(result: &mut Cut, cut0: &Cut, cut1: &Cut) -> bool {
    assert!(!result.used);
    let merged = if cut0.num_leaves <= cut1.num_leaves {
        merge_ordered(result, cut1, cut0)
    } else {
        merge_ordered(result, cut0, cut1)
    };
    if !merged {
        return false;
    }
    result.sign = cut0.sign | cut1.sign;
    result.used = true;
    true
}

/// Port of Dar_CutTruthPhase (darCut.c): positions of `sub`'s leaves inside `cut`.
fn truth_phase(cut: &Cut, sub: &Cut) -> u32 {
    let mut phase = 0;
    let mut k = 0;
    for (i, &leaf) in cut.leaves().iter().enumerate() {
        if k == usize::from(sub.num_leaves) {
            break;
        }
        if leaf < sub.leaves[k] {
            continue;
        }
        assert_eq!(leaf, sub.leaves[k], "cut leaves are not a superset");
        phase |= 1 << i;
        k += 1;
    }
    phase
}

/// Port of Dar_CutTruthSwapAdjacentVars (darCut.c).
fn swap_adjacent_vars(truth: u32, var: i32) -> u32 {
    match var {
        0 => (truth & 0x9999_9999) | ((truth & 0x2222_2222) << 1) | ((truth & 0x4444_4444) >> 1),
        1 => (truth & 0xC3C3_C3C3) | ((truth & 0x0C0C_0C0C) << 2) | ((truth & 0x3030_3030) >> 2),
        2 => (truth & 0xF00F_F00F) | ((truth & 0x00F0_00F0) << 4) | ((truth & 0x0F00_0F00) >> 4),
        _ => panic!("swap of adjacent variables {var} and {}", var + 1),
    }
}

/// Port of Dar_CutTruthStretch (darCut.c).
fn truth_stretch(mut truth: u32, num_vars: u8, phase: u32) -> u32 {
    let mut var = i32::from(num_vars) - 1;
    for i in (0..4).rev() {
        if phase & (1 << i) != 0 {
            for k in var..i {
                truth = swap_adjacent_vars(truth, k);
            }
            var -= 1;
        }
    }
    assert_eq!(var, -1, "stretch phase does not match the variable count");
    truth
}

/// Port of Dar_CutTruthShrink (darCut.c).
fn truth_shrink(mut truth: u32, phase: u32) -> u32 {
    let mut var = 0;
    for i in 0..4 {
        if phase & (1 << i) != 0 {
            for k in (var..i).rev() {
                truth = swap_adjacent_vars(truth, k);
            }
            var += 1;
        }
    }
    truth
}

/// Port of Dar_CutTruth (darCut.c).
fn cut_truth(cut: &Cut, cut0: &Cut, cut1: &Cut, compl0: bool, compl1: bool) -> u32 {
    let truth0 = u32::from(cut0.truth);
    let truth1 = u32::from(cut1.truth);
    let truth0 = if compl0 { !truth0 } else { truth0 };
    let truth1 = if compl1 { !truth1 } else { truth1 };
    let truth0 = truth_stretch(truth0, cut0.num_leaves, truth_phase(cut, cut0));
    let truth1 = truth_stretch(truth1, cut1.num_leaves, truth_phase(cut, cut1));
    truth0 & truth1
}

/// Port of Dar_CutSuppMinimize (darCut.c). Returns whether leaves were removed.
fn supp_minimize(cut: &mut Cut) -> bool {
    const MASKS: [[u32; 2]; 4] = [
        [0x5555, 0xAAAA],
        [0x3333, 0xCCCC],
        [0x0F0F, 0xF0F0],
        [0x00FF, 0xFF00],
    ];
    assert!(cut.used);
    let truth = u32::from(cut.truth);
    let mut phase = 0u32;
    let mut num_leaves = cut.num_leaves;
    for (i, masks) in MASKS.iter().enumerate().take(usize::from(cut.num_leaves)) {
        if truth & masks[0] == (truth & masks[1]) >> (1 << i) {
            num_leaves -= 1;
        } else {
            phase |= 1 << i;
        }
    }
    if num_leaves == cut.num_leaves {
        return false;
    }
    cut.truth = (truth_shrink(truth, phase) & 0xFFFF) as u16;
    cut.sign = 0;
    let mut k = 0;
    for i in 0..usize::from(cut.num_leaves) {
        if phase & (1 << i) == 0 {
            continue;
        }
        cut.leaves[k] = cut.leaves[i];
        cut.sign |= cut_sign(cut.leaves[i]);
        k += 1;
    }
    assert_eq!(k, usize::from(num_leaves));
    cut.num_leaves = num_leaves;
    true
}

/// Constant or single-literal function of a trivial cut found by the rewriting loop.
pub(crate) fn trivial_cut_function(cut: &Cut) -> Signal {
    match cut.num_leaves {
        0 => {
            assert!(cut.truth == 0 || cut.truth == 0xFFFF);
            Signal::CONST1.not_cond(cut.truth == 0)
        }
        1 => {
            assert!(cut.truth == 0xAAAA || cut.truth == 0x5555);
            Signal::new(cut.leaves[0], cut.truth == 0x5555)
        }
        n => panic!("cut with {n} leaves is not trivial"),
    }
}
