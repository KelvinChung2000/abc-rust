//! Conversions between the crate's [`Aig`] (ABC's `Gia_Man_t`) and [`AigMan`] (ABC's
//! `Aig_Man_t`) from giaAig.c, and the choice miter of giaDup.c.

use super::DarError;
use super::aig_man::{AigMan, ObjId, Signal};
use crate::aig::dup::copy_lit;
use crate::aig::strash::Strash;
use crate::aig::{Aig, Lit, Node, Var};

fn signal_of(copy: &[Option<Signal>], lit: Lit) -> Signal {
    copy[lit.var().index()]
        .unwrap_or_else(|| panic!("{:?} was not converted", lit.var()))
        .not_cond(lit.is_complemented())
}

/// Port of Gia_ManToAig_rec (giaAig.c) without choices.
fn to_aig_man_rec(aig: &Aig, man: &mut AigMan, copy: &mut [Option<Signal>], var: Var) {
    if copy[var.index()].is_some() {
        return;
    }
    match aig.node(var) {
        Node::And { fanin0, fanin1 } => {
            to_aig_man_rec(aig, man, copy, fanin0.var());
            to_aig_man_rec(aig, man, copy, fanin1.var());
            let and = man.and(signal_of(copy, fanin0), signal_of(copy, fanin1));
            copy[var.index()] = Some(and);
        }
        node => panic!("{var:?} ({node:?}) has no copy"),
    }
}

/// Port of Gia_ManToAig (giaAig.c) with `fChoices = 0`. `ci_levels` plays the role of
/// `p->vLevels` restricted to the CIs.
pub(crate) fn to_aig_man(aig: &Aig, ci_levels: Option<&[u32]>) -> Result<AigMan, DarError> {
    if let Some(levels) = ci_levels
        && levels.len() != aig.cis().len()
    {
        return Err(DarError::CiLevelCount {
            expected: aig.cis().len(),
            actual: levels.len(),
        });
    }
    let mut man = AigMan::new();
    let mut copy: Vec<Option<Signal>> = vec![None; aig.num_vars()];
    copy[Var::CONST.index()] = Some(Signal::CONST0);
    let mut new_cis = Vec::with_capacity(aig.cis().len());
    for &ci in aig.cis() {
        let new_ci = man.create_ci();
        copy[ci.index()] = Some(Signal::new(new_ci, false));
        new_cis.push(new_ci);
    }
    if let Some(levels) = ci_levels {
        for (&new_ci, &level) in new_cis.iter().zip(levels) {
            man.set_level(new_ci, level);
        }
    }
    for &co in aig.cos() {
        to_aig_man_rec(aig, &mut man, &mut copy, co.var());
        man.create_co(signal_of(&copy, co));
    }
    Ok(man)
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
fn from_aig_man_rec(man: &AigMan, aig: &mut Aig, copy: &mut [Option<Lit>], id: ObjId) {
    if copy[id.index()].is_some() {
        return;
    }
    assert!(man.is_node(id), "{id:?} is not an AND node");
    from_aig_man_rec(man, aig, copy, man.fanin0(id));
    from_aig_man_rec(man, aig, copy, man.fanin1(id));
    let lit0 = lit_of(copy, man.child0(id));
    let lit1 = lit_of(copy, man.child1(id));
    copy[id.index()] = Some(aig.append_and(lit0, lit1));
}

/// Port of Gia_ManFromAig (giaAig.c) without choices.
pub(crate) fn from_aig_man(man: &AigMan) -> Aig {
    let mut aig = Aig::new();
    let mut copy: Vec<Option<Lit>> = vec![None; man.num_ids()];
    copy[ObjId::CONST1.index()] = Some(Lit::TRUE);
    for &ci in man.cis() {
        copy[ci.index()] = Some(aig.add_ci());
    }
    for &co in man.cos() {
        from_aig_man_rec(man, &mut aig, &mut copy, man.fanin0(co));
    }
    for &co in man.cos() {
        let driver = lit_of(&copy, man.child0(co));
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
