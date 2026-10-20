//! AIG refactoring by ISOP factoring of reconvergence-driven cuts, ABC's darRefact.c.

use super::strash::{ObjId, Signal, StrashAig};
use crate::truth::factor::{Dag, FactoredForm, sop_factor};
use crate::truth::isop::isop;

/// `ABC_INFINITY`.
const INFINITY_LEVEL: i32 = 1_000_000_000;
/// `nMffcMin` of Dar_ManDefaultRefParams.
const MFFC_MIN: i32 = 2;
/// `nLeafMax` of Dar_ManDefaultRefParams.
const LEAF_MAX: usize = 12;
/// Fanout limit passed to Aig_ManFindCut.
const FIND_CUT_FANOUT_LIMIT: u32 = 50;
/// Depth of the MFFC support window below the node.
const MFFC_LEVEL_WINDOW: u32 = 10;
/// Width of `Kit_Node_t::Level`.
const KIT_LEVEL_MASK: u32 = 0x3FFF;

/// Options of Dar_ManRefactor that differ between the steps of the scripts. Default equals
/// Dar_ManDefaultRefParams; `nMffcMin = 2`, `nLeafMax = 12` and `fExtend = 0` are fixed.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct RefactorParams {
    /// `fUpdateLevel`.
    pub(crate) update_level: bool,
    /// `fUseZeros`.
    pub(crate) use_zeros: bool,
}

/// Best factored form of the current node (`pGraphBest`, `vLeavesBest`).
struct Best {
    gain: i32,
    form: FactoredForm,
    /// `Kit_GraphRootLevel` as left by Dar_RefactTryGraph.
    root_level: u32,
    leaves: Vec<ObjId>,
}

/// Port of Dar_RefactTryGraph (darRefact.c). Returns the number of added nodes and the root
/// level, or `None` for `-1`.
fn try_graph(
    aig: &StrashAig,
    root: ObjId,
    cut: &[ObjId],
    form: &FactoredForm,
    node_max: i32,
    level_max: i32,
) -> Option<(i32, u32)> {
    let dag = match form {
        FactoredForm::Const(_) => return Some((0, 0)),
        FactoredForm::Dag(dag) if dag.is_var() => return Some((0, 0)),
        FactoredForm::Dag(dag) => dag,
    };
    let size = dag.num_leaves + dag.ands.len();
    let mut funcs: Vec<Option<Signal>> = vec![None; size];
    let mut levels: Vec<u32> = vec![0; size];
    for (i, &leaf) in cut.iter().enumerate().take(dag.num_leaves) {
        funcs[i] = Some(Signal::new(leaf, false));
        let level = aig.level(leaf);
        assert!(level < (1 << 24) - 1);
        levels[i] = level & KIT_LEVEL_MASK;
    }
    let mut counter = 0;
    for (j, &[edge0, edge1]) in dag.ands.iter().enumerate() {
        let node = dag.num_leaves + j;
        let mut found: Option<(Signal, Signal, Signal)> = None;
        if let (Some(func0), Some(func1)) = (funcs[edge0.node], funcs[edge1.node]) {
            let and0 = func0.not_cond(edge0.complemented);
            let and1 = func1.not_cond(edge1.complemented);
            if let Some(and) = aig.lookup_two(and0, and1) {
                if and.id() == root {
                    return None;
                }
                found = Some((and, and0, and1));
            }
        }
        if found.is_none_or(|(and, _, _)| aig.is_trav_id_current(and.id())) {
            counter += 1;
            if counter > node_max {
                return None;
            }
        }
        let mut level_new = 1 + levels[edge0.node].max(levels[edge1.node]) as i32;
        if let Some((and, and0, and1)) = found {
            if and.id() == ObjId::CONST1 {
                level_new = 0;
            } else if and.id() == and0.id() {
                level_new = aig.level(and0.id()) as i32;
            } else if and.id() == and1.id() {
                level_new = aig.level(and1.id()) as i32;
            }
        }
        if level_new > level_max {
            return None;
        }
        funcs[node] = found.map(|(and, _, _)| and);
        levels[node] = level_new as u32 & KIT_LEVEL_MASK;
    }
    Some((counter, levels[dag.root.node]))
}

/// Port of Dar_RefactBuildGraph (darRefact.c).
fn build_graph(aig: &mut StrashAig, cut: &[ObjId], form: &FactoredForm) -> Signal {
    let dag: &Dag = match form {
        FactoredForm::Const(value) => {
            return if *value {
                Signal::CONST1
            } else {
                Signal::CONST0
            };
        }
        FactoredForm::Dag(dag) => dag,
    };
    if dag.is_var() {
        return Signal::new(cut[dag.root.node], dag.root.complemented);
    }
    let mut funcs: Vec<Signal> = cut[..dag.num_leaves]
        .iter()
        .map(|&leaf| Signal::new(leaf, false))
        .collect();
    for &[edge0, edge1] in &dag.ands {
        let and0 = funcs[edge0.node].not_cond(edge0.complemented);
        let and1 = funcs[edge1.node].not_cond(edge1.complemented);
        funcs.push(aig.and(and0, and1));
    }
    assert_eq!(
        dag.root.node,
        funcs.len() - 1,
        "root is not the last graph node"
    );
    funcs[dag.root.node].not_cond(dag.root.complemented)
}

/// One factored form of TryCuts, accepted into `best` by ABC's rule.
fn consider(
    best: &mut Option<Best>,
    saved: i32,
    added: Option<(i32, u32)>,
    form: FactoredForm,
    cut: &[ObjId],
) {
    let Some((added, root_level)) = added else {
        return;
    };
    let gain = saved - added;
    let gain_best = best.as_ref().map_or(-1, |best| best.gain);
    let better = gain_best < gain
        || (gain_best == gain
            && (matches!(form, FactoredForm::Const(_))
                || best
                    .as_ref()
                    .is_some_and(|best| root_level < best.root_level)));
    if better {
        *best = Some(Best {
            gain,
            form,
            root_level,
            leaves: cut.to_vec(),
        });
    }
}

/// Port of Dar_ManRefactorTryCuts (darRefact.c) for the single cut of the default path.
fn try_cuts(
    aig: &mut StrashAig,
    obj: ObjId,
    cut: &[ObjId],
    saved: i32,
    required: i32,
    use_zeros: bool,
) -> Option<Best> {
    assert!(!cut.is_empty());
    let nodes = aig.collect_cut(obj, cut);
    let mut truth = aig.cut_truth(obj, cut, &nodes);
    let num_vars = cut.len();
    let constant = if truth.iter().all(|&word| word == 0) {
        Some(false)
    } else if truth.iter().all(|&word| word == u32::MAX) {
        Some(true)
    } else {
        None
    };
    if let Some(value) = constant {
        return Some(Best {
            gain: aig.mffc_supp(obj, 0, None),
            form: FactoredForm::Const(value),
            root_level: 0,
            leaves: cut.to_vec(),
        });
    }
    let node_max = saved - i32::from(!use_zeros);
    let mut best = None;
    for complement in [false, true] {
        if complement {
            for word in truth.iter_mut() {
                *word = !*word;
            }
        }
        let Some(cover) = isop(&truth, num_vars, false) else {
            continue;
        };
        let form = sop_factor(&cover.cubes, complement, num_vars);
        let added = try_graph(aig, obj, cut, &form, node_max, required);
        consider(&mut best, saved, added, form, cut);
    }
    best
}

/// Port of Dar_ManRefactor (darRefact.c) without the time limit.
pub(crate) fn refactor(aig: &mut StrashAig, params: RefactorParams) {
    aig.cleanup();
    aig.fanout_start();
    if params.update_level {
        aig.start_reverse_levels();
    }
    let num_old = aig.num_ids();
    let mut cut: Vec<ObjId> = Vec::new();
    let mut i = 0;
    while i < aig.num_ids() {
        let id = ObjId::from_index(i);
        i += 1;
        if !aig.exists(id) || !aig.is_node(id) {
            continue;
        }
        if id.index() > num_old {
            break;
        }
        let level_min = aig.level(id).saturating_sub(MFFC_LEVEL_WINDOW);
        let mut saved = aig.mffc_supp(id, level_min, Some(&mut cut));
        if saved < MFFC_MIN {
            continue;
        }
        if cut.len() > LEAF_MAX {
            aig.find_cut(id, &mut cut, LEAF_MAX, FIND_CUT_FANOUT_LIMIT);
            saved = aig.mffc_label_cut(id, &cut);
        }
        let required = if aig.has_reverse_levels() {
            aig.required_level(id)
        } else {
            INFINITY_LEVEL
        };
        let Some(best) = try_cuts(aig, id, &cut, saved, required, params.use_zeros) else {
            continue;
        };
        if !(best.gain > 0 || (best.gain == 0 && params.use_zeros)) {
            continue;
        }
        let nodes_before = aig.num_nodes();
        let new = build_graph(aig, &best.leaves, &best.form);
        aig.replace(id, new, params.update_level);
        let nodes_after = aig.num_nodes();
        assert!(
            i64::from(best.gain) <= nodes_before as i64 - nodes_after as i64,
            "refactoring gained less than estimated"
        );
    }
    aig.fanout_stop();
    if params.update_level {
        aig.stop_reverse_levels();
    }
    aig.cleanup();
    aig.check();
}
