//! Conversions between the crate's [`Aig`] (ABC's `Gia_Man_t`) and [`StrashAig`] (ABC's
//! `Aig_Man_t`) from giaAig.c, and the choice miter of giaDup.c.

use super::DarError;
use super::strash::{ObjId, Signal, StrashAig};
use crate::aig::dup::copy_lit;
use crate::aig::strash::Strash;
use crate::aig::{Aig, Lit, Node, Var};

fn signal_of(copy: &[Option<Signal>], lit: Lit) -> Signal {
    copy[lit.var().index()]
        .unwrap_or_else(|| panic!("{:?} was not converted", lit.var()))
        .not_cond(lit.is_complemented())
}

/// Port of Gia_ManToAig_rec (giaAig.c) without choices.
fn to_strash_rec(aig: &Aig, strash: &mut StrashAig, copy: &mut [Option<Signal>], var: Var) {
    if copy[var.index()].is_some() {
        return;
    }
    match aig.node(var) {
        Node::And { fanin0, fanin1 } => {
            to_strash_rec(aig, strash, copy, fanin0.var());
            to_strash_rec(aig, strash, copy, fanin1.var());
            let and = strash.and(signal_of(copy, fanin0), signal_of(copy, fanin1));
            copy[var.index()] = Some(and);
        }
        node => panic!("{var:?} ({node:?}) has no copy"),
    }
}

/// Port of Gia_ManToAig (giaAig.c) with `fChoices = 0`. `ci_levels` plays the role of
/// `p->vLevels` restricted to the CIs.
pub(crate) fn to_strash(aig: &Aig, ci_levels: Option<&[u32]>) -> Result<StrashAig, DarError> {
    if let Some(levels) = ci_levels
        && levels.len() != aig.cis().len()
    {
        return Err(DarError::CiLevelCount {
            expected: aig.cis().len(),
            actual: levels.len(),
        });
    }
    let mut strash = StrashAig::new();
    let mut copy: Vec<Option<Signal>> = vec![None; aig.num_vars()];
    copy[Var::CONST.index()] = Some(Signal::CONST0);
    let mut new_cis = Vec::with_capacity(aig.cis().len());
    for &ci in aig.cis() {
        let new_ci = strash.create_ci();
        copy[ci.index()] = Some(Signal::new(new_ci, false));
        new_cis.push(new_ci);
    }
    if let Some(levels) = ci_levels {
        for (&new_ci, &level) in new_cis.iter().zip(levels) {
            strash.set_level(new_ci, level);
        }
    }
    for &co in aig.cos() {
        to_strash_rec(aig, &mut strash, &mut copy, co.var());
        strash.create_co(signal_of(&copy, co));
    }
    Ok(strash)
}

/// `Gia_ObjChild0Copy` / `Gia_ObjChild1Copy` of giaAig.c.
fn lit_of(copy: &[Option<Lit>], signal: Signal) -> Lit {
    let base =
        copy[signal.id().index()].unwrap_or_else(|| panic!("{:?} was not converted", signal.id()));
    if signal.is_complemented() {
        !base
    } else {
        base
    }
}

/// Port of Gia_ManFromAig_rec (giaAig.c) without choices.
fn from_strash_rec(strash: &StrashAig, aig: &mut Aig, copy: &mut [Option<Lit>], id: ObjId) {
    if copy[id.index()].is_some() {
        return;
    }
    assert!(strash.is_node(id), "{id:?} is not an AND node");
    from_strash_rec(strash, aig, copy, strash.fanin0(id));
    from_strash_rec(strash, aig, copy, strash.fanin1(id));
    let lit0 = lit_of(copy, strash.child0(id));
    let lit1 = lit_of(copy, strash.child1(id));
    copy[id.index()] = Some(aig.append_and(lit0, lit1));
}

/// Port of Gia_ManFromAig (giaAig.c) without choices.
pub(crate) fn from_strash(strash: &StrashAig) -> Aig {
    let mut aig = Aig::new();
    let mut copy: Vec<Option<Lit>> = vec![None; strash.num_ids()];
    copy[ObjId::CONST1.index()] = Some(Lit::TRUE);
    for &ci in strash.cis() {
        copy[ci.index()] = Some(aig.add_ci());
    }
    for &co in strash.cos() {
        from_strash_rec(strash, &mut aig, &mut copy, strash.fanin0(co));
    }
    for &co in strash.cos() {
        let driver = lit_of(&copy, strash.child0(co));
        aig.add_co(driver);
    }
    aig
}

/// Port of Gia_ManChoiceMiter_rec (giaDup.c) for an AND or CI var.
fn choice_miter_rec(miter: &mut Strash, snapshot: &Aig, copy: &mut [Option<Lit>], var: Var) -> Lit {
    if let Some(done) = copy[var.index()] {
        return done;
    }
    let Node::And { fanin0, fanin1 } = snapshot.node(var) else {
        panic!("{var:?} of a snapshot has no copy");
    };
    choice_miter_rec(miter, snapshot, copy, fanin0.var());
    choice_miter_rec(miter, snapshot, copy, fanin1.var());
    let and = miter.and(copy_lit(copy, fanin0), copy_lit(copy, fanin1));
    copy[var.index()] = Some(and);
    and
}

/// Port of Gia_ManChoiceMiter (giaDup.c): one AIG over shared CIs whose COs are, for each
/// output `k` in turn, output `k` of every snapshot in the given order (`k * n + i`).
///
/// # Panics
/// If `snapshots` is empty or the snapshots differ in CI or CO count (ABC asserts the same).
pub fn choice_miter(snapshots: &[Aig]) -> Aig {
    let first = snapshots
        .first()
        .expect("choice miter needs at least one snapshot");
    for (index, snapshot) in snapshots.iter().enumerate() {
        assert!(
            snapshot.cis().len() == first.cis().len() && snapshot.cos().len() == first.cos().len(),
            "snapshot {index} has {} CIs and {} COs, snapshot 0 has {} CIs and {} COs",
            snapshot.cis().len(),
            snapshot.cos().len(),
            first.cis().len(),
            first.cos().len()
        );
    }
    let mut miter = Strash::new();
    let mut copies: Vec<Vec<Option<Lit>>> = snapshots
        .iter()
        .map(|snapshot| {
            let mut copy = vec![None; snapshot.num_vars()];
            copy[Var::CONST.index()] = Some(Lit::FALSE);
            copy
        })
        .collect();
    for k in 0..first.cis().len() {
        let ci = miter.add_ci();
        for (snapshot, copy) in snapshots.iter().zip(copies.iter_mut()) {
            copy[snapshot.cis()[k].index()] = Some(ci);
        }
    }
    for k in 0..first.cos().len() {
        for (snapshot, copy) in snapshots.iter().zip(copies.iter_mut()) {
            let co = snapshot.cos()[k];
            choice_miter_rec(&mut miter, snapshot, copy, co.var());
            miter.add_co(copy_lit(copy, co));
        }
    }
    miter.into_aig()
}
