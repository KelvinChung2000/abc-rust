//! Algebraic AND balancing, ABC's darBalance.c (`Dar_ManBalance` without a timing manager and
//! without barrier buffers).

use std::cmp::Ordering;

use super::strash::{ObjId, Signal, StrashAig};

/// Supergate size above which Dar_BalanceCone_rec stops expanding.
const SUPER_SIZE_LIMIT: usize = 10_000;

/// Port of Dar_BalanceCone_rec (darBalance.c).
fn cone_rec(old: &StrashAig, root: ObjId, obj: Signal, sup: &mut Vec<Signal>) {
    if obj.id() != root
        && (obj.is_complemented()
            || !old.is_node(obj.id())
            || old.refs(obj.id()) > 1
            || sup.len() > SUPER_SIZE_LIMIT)
    {
        sup.push(obj);
        return;
    }
    assert!(!obj.is_complemented());
    assert!(old.is_node(obj.id()));
    cone_rec(old, root, old.obj_real(old.child0(obj.id())), sup);
    cone_rec(old, root, old.obj_real(old.child1(obj.id())), sup);
}

/// Port of Dar_BalanceUniqify (darBalance.c) for AND supergates. Empties `sup` if it holds a
/// literal and its complement.
fn uniqify(sup: &mut Vec<Signal>) {
    sup.sort_by_key(|signal| signal.raw());
    let mut unique = Vec::with_capacity(sup.len());
    for (i, &temp) in sup.iter().enumerate() {
        let Some(&next) = sup.get(i + 1) else {
            unique.push(temp);
            break;
        };
        if temp == !next {
            sup.clear();
            return;
        }
        if temp != next {
            unique.push(temp);
        }
    }
    *sup = unique;
}

/// Port of Dar_BalanceCone (darBalance.c).
fn cone(old: &StrashAig, root: ObjId) -> Vec<Signal> {
    assert!(old.is_node(root));
    let mut sup = Vec::new();
    cone_rec(old, root, Signal::new(root, false), &mut sup);
    uniqify(&mut sup);
    sup
}

/// Port of Dar_BalanceFindLeft (darBalance.c).
fn find_left(new: &StrashAig, sup: &[Signal]) -> usize {
    if sup.len() < 3 {
        return 0;
    }
    let level_right = new.level(sup[sup.len() - 2].id());
    let mut current = sup.len() - 2;
    while current > 0 && new.level(sup[current - 1].id()) == level_right {
        current -= 1;
    }
    current
}

/// Port of Dar_BalancePermute (darBalance.c) for AND supergates.
fn permute(new: &StrashAig, sup: &mut [Signal], left_bound: usize) {
    let right_bound = sup.len() - 2;
    assert!(left_bound <= right_bound);
    if left_bound == right_bound {
        return;
    }
    let obj1 = sup[right_bound + 1];
    let obj2 = sup[right_bound];
    if obj1.id() == ObjId::CONST1 || obj2.id() == ObjId::CONST1 || obj1.id() == obj2.id() {
        return;
    }
    for i in (left_bound..=right_bound).rev() {
        let obj3 = sup[i];
        if obj3.id() == ObjId::CONST1 {
            sup[i] = obj2;
            sup[right_bound] = obj3;
            return;
        }
        if obj1.id() == obj3.id() || new.lookup_ghost(obj1, obj3).is_some() {
            if obj3 == obj2 {
                return;
            }
            sup[i] = obj2;
            sup[right_bound] = obj3;
            return;
        }
    }
}

/// Port of Aig_NodeCompareLevelsDecrease (darBalance.c): level, then id, both decreasing.
fn compare_levels_decrease(new: &StrashAig, a: Signal, b: Signal) -> Ordering {
    new.level(b.id())
        .cmp(&new.level(a.id()))
        .then(b.id().cmp(&a.id()))
}

/// Port of Dar_BalancePushUniqueOrderByLevel (darBalance.c) for AND supergates.
fn push_unique_order_by_level(new: &StrashAig, sup: &mut Vec<Signal>, obj: Signal) {
    if sup.contains(&obj) {
        return;
    }
    sup.push(obj);
    for i in (1..sup.len()).rev() {
        if new.level(sup[i].id()) <= new.level(sup[i - 1].id()) {
            break;
        }
        sup.swap(i, i - 1);
    }
}

/// Port of Dar_BalanceBuildSuper (darBalance.c) for AND supergates.
fn build_super(new: &mut StrashAig, mut sup: Vec<Signal>, update_level: bool) -> Signal {
    assert!(sup.len() > 1);
    sup.sort_by(|&a, &b| compare_levels_decrease(new, a, b));
    while sup.len() > 1 {
        let left_bound = if update_level {
            find_left(new, &sup)
        } else {
            0
        };
        permute(new, &mut sup, left_bound);
        let obj1 = sup.pop().expect("supergate entry");
        let obj2 = sup.pop().expect("supergate entry");
        let and = new.and(obj1, obj2);
        push_unique_order_by_level(new, &mut sup, and);
    }
    sup.first().copied().unwrap_or(Signal::CONST0)
}

/// Port of Dar_Balance_rec (darBalance.c) without the time limit.
fn balance_rec(
    old: &StrashAig,
    new: &mut StrashAig,
    copy: &mut [Option<Signal>],
    id: ObjId,
    update_level: bool,
) -> Signal {
    assert!(!old.is_buf(id));
    if let Some(done) = copy[id.index()] {
        return done;
    }
    assert!(old.is_node(id));
    let mut sup = cone(old, id);
    if sup.is_empty() {
        copy[id.index()] = Some(Signal::CONST0);
        return Signal::CONST0;
    }
    for entry in sup.iter_mut() {
        let balanced = balance_rec(old, new, copy, entry.id(), update_level);
        *entry = balanced.not_cond(entry.is_complemented());
    }
    if sup.len() == 1 {
        return sup[0];
    }
    let result = build_super(new, sup, update_level);
    assert!(copy[id.index()].is_none());
    copy[id.index()] = Some(result);
    result
}

/// Port of Dar_ManBalance (darBalance.c) without a timing manager and barrier buffers.
pub(crate) fn balance(old: &StrashAig, update_level: bool) -> StrashAig {
    let mut new = StrashAig::new();
    let mut copy: Vec<Option<Signal>> = vec![None; old.num_ids()];
    copy[ObjId::CONST1.index()] = Some(Signal::CONST1);
    for &ci in old.cis() {
        let new_ci = new.create_ci();
        new.set_level(new_ci, old.level(ci));
        copy[ci.index()] = Some(Signal::new(new_ci, false));
    }
    for &co in old.cos() {
        let driver = old.obj_real(old.child0(co));
        let balanced = balance_rec(old, &mut new, &mut copy, driver.id(), update_level);
        new.create_co(balanced.not_cond(driver.is_complemented()));
    }
    new.cleanup();
    new.check();
    new
}
