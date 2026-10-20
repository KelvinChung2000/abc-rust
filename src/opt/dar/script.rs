//! Synthesis scripts of ABC's darScript.c used by `&dc2` and by the snapshot phase of `&dch`.

use super::balance::balance;
use super::gia::from_strash;
use super::refactor::{RefactorParams, refactor};
use super::rewrite::{RewriteParams, rewrite};
use super::strash::StrashAig;
use crate::aig::Aig;

/// Fanout count above which Dar_NewChoiceSynthesisGuard counts a node.
const GUARD_FANOUT: u32 = 1000;
/// Count above which Dar_NewChoiceSynthesisGuard disables level updating.
const GUARD_LIMIT: u32 = 10;

/// Dar_ManRewrite followed by Aig_ManDupDfs.
fn rewrite_dup(mut aig: StrashAig, params: RewriteParams) -> StrashAig {
    rewrite(&mut aig, params);
    aig.dup_dfs()
}

/// Dar_ManRefactor followed by Aig_ManDupDfs.
fn refactor_dup(mut aig: StrashAig, params: RefactorParams) -> StrashAig {
    refactor(&mut aig, params);
    aig.dup_dfs()
}

/// Port of Dar_ManCompress2 (darScript.c) with `fBalance = 1`, `fFanout = 1`, `fPower = 0`.
pub(crate) fn compress2(aig: &StrashAig, update_level: bool) -> StrashAig {
    let mut rw = RewriteParams {
        update_level,
        use_zeros: false,
    };
    let mut rf = RefactorParams {
        update_level,
        use_zeros: false,
    };
    let aig = aig.dup_dfs();
    let aig = rewrite_dup(
        aig,
        RewriteParams {
            update_level: false,
            ..rw
        },
    );
    let aig = refactor_dup(aig, rf);
    let aig = balance(&aig, update_level);
    let aig = rewrite_dup(aig, rw);
    rw.use_zeros = true;
    rf.use_zeros = true;
    let aig = rewrite_dup(aig, rw);
    let aig = balance(&aig, update_level);
    let aig = refactor_dup(aig, rf);
    let aig = rewrite_dup(aig, rw);
    balance(&aig, update_level)
}

/// Port of Dar_NewCompress (darScript.c) with `fBalance = 1`, `fPower = 0`.
fn new_compress(aig: StrashAig, update_level: bool) -> StrashAig {
    let mut rw = RewriteParams {
        update_level,
        use_zeros: false,
    };
    let rf = RefactorParams {
        update_level,
        use_zeros: false,
    };
    let aig = rewrite_dup(aig, rw);
    let aig = refactor_dup(aig, rf);
    let aig = balance(&aig, update_level);
    rw.use_zeros = true;
    rewrite_dup(aig, rw)
}

/// Port of Dar_NewCompress2 (darScript.c) with `fBalance = 1`, `fFanout = 1`, `fPower = 0`.
fn new_compress2(aig: StrashAig, update_level: bool, light: bool) -> StrashAig {
    let mut rw = RewriteParams {
        update_level,
        use_zeros: false,
    };
    let mut rf = RefactorParams {
        update_level,
        use_zeros: false,
    };
    let mut aig = aig;
    if !light {
        aig = rewrite_dup(aig, rw);
        aig = refactor_dup(aig, rf);
    }
    aig = balance(&aig, update_level);
    if !light {
        aig = rewrite_dup(aig, rw);
    }
    rw.use_zeros = true;
    rf.use_zeros = true;
    aig = rewrite_dup(aig, rw);
    if !light {
        aig = balance(&aig, update_level);
    }
    aig = refactor_dup(aig, rf);
    if !light {
        aig = rewrite_dup(aig, rw);
    }
    balance(&aig, update_level)
}

/// Port of Dar_NewChoiceSynthesisGuard (darScript.c).
fn high_fanout_guard(aig: &StrashAig) -> bool {
    let count: u32 = (0..aig.num_ids())
        .map(super::strash::ObjId::from_index)
        .filter(|&id| aig.exists(id) && aig.is_node(id) && aig.refs(id) > GUARD_FANOUT)
        .map(|id| aig.refs(id) / GUARD_FANOUT)
        .sum();
    count > GUARD_LIMIT
}

/// Port of Dar_NewChoiceSynthesis (darScript.c) with `fBalance = 1`, `fUpdateLevel = 1`,
/// `fPower = 0`, stopped before Gia_ManChoiceMiter. Returns the snapshots in the order ABC
/// passes them to the miter: after Dar_NewCompress2, after Dar_NewCompress, original.
pub(crate) fn new_choice_synthesis(aig: StrashAig, light: bool) -> Vec<Aig> {
    let update_level = !high_fanout_guard(&aig);
    let original = from_strash(&aig);
    let aig = new_compress(aig, update_level);
    let compressed = from_strash(&aig);
    let aig = new_compress2(aig, update_level, light);
    let compressed2 = from_strash(&aig);
    vec![compressed2, compressed, original]
}
