//! Generic GIA duplicators (giaDup.c, giaScl.c, giaTim.c). Each creates nodes in the order ABC
//! creates them. `values` vectors hold the copy of each source var (`pObj->Value`), `None`
//! where ABC's value is `~0`.

use super::equiv::{EquivClasses, Repr};
use super::seq::SeqAig;
use super::{Aig, Lit, Node, Var};

/// Copy map with only the constant set (`Gia_ManConst0(p)->Value = 0`).
pub fn start_values(num_vars: usize) -> Vec<Option<Lit>> {
    let mut values = vec![None; num_vars];
    values[Var::CONST.index()] = Some(Lit::FALSE);
    values
}

/// `Gia_ObjFanin0Copy`: the copy of `lit`'s var with `lit`'s complement.
///
/// # Panics
/// If the var of `lit` has no copy.
pub fn copy_lit(values: &[Option<Lit>], lit: Lit) -> Lit {
    values[lit.var().index()]
        .unwrap_or_else(|| panic!("{:?} is used before it was copied", lit.var()))
        .not_cond(lit.is_complemented())
}

enum Step {
    Enter(Var),
    Exit(Var),
}

/// Port of Gia_ManHasDangling (giaUtil.c): whether some AND has no fanout.
pub fn has_dangling(aig: &Aig) -> bool {
    let refs = aig.fanout_counts();
    aig.and_vars().any(|var| refs[var.index()] == 0)
}

/// Port of Gia_ManCombMarkUsed (giaScl.c): `true` for the ANDs in some CO cone.
fn comb_used(aig: &Aig) -> Vec<bool> {
    let mut used = vec![false; aig.num_vars()];
    let mut stack: Vec<Var> = aig.cos().iter().map(|co| co.var()).collect();
    while let Some(var) = stack.pop() {
        if used[var.index()] || !aig.is_and(var) {
            continue;
        }
        used[var.index()] = true;
        let (fanin0, fanin1) = aig.fanins(var);
        stack.push(fanin0.var());
        stack.push(fanin1.var());
    }
    used
}

/// Port of Gia_ManCleanup (giaScl.c: Gia_ManCombMarkUsed, Gia_ManDupMarked): drops ANDs outside
/// every CO cone, keeping all CIs and the object order. Returns the copy of each old var.
pub fn cleanup(aig: &Aig) -> (Aig, Vec<Option<Lit>>) {
    let used = comb_used(aig);
    let mut new = Aig::new();
    let mut values = start_values(aig.num_vars());
    for index in 1..aig.num_vars() {
        let var = Var::from_index(index);
        match aig.node(var) {
            Node::Const => unreachable!("only var 0 is the constant"),
            Node::Ci { .. } => values[index] = Some(new.add_ci()),
            Node::And { .. } if used[index] => {
                let (fanin0, fanin1) = aig.fanins(var);
                values[index] =
                    Some(new.append_and(copy_lit(&values, fanin0), copy_lit(&values, fanin1)));
            }
            Node::And { .. } => {}
        }
    }
    for &co in aig.cos() {
        new.add_co(copy_lit(&values, co));
    }
    (new, values)
}

/// Port of Gia_ManCleanupRemap (giaTim.c): pushes `values` through the copy map of a later
/// duplication.
pub fn cleanup_remap(values: &mut [Option<Lit>], later: &[Option<Lit>]) {
    for value in values.iter_mut().skip(1) {
        *value = value.and_then(|lit| {
            later[lit.var().index()].map(|copy| copy.not_cond(lit.is_complemented()))
        });
    }
}

/// Copies the ANDs of `src` in object order through `values`, appending to `new`.
fn copy_ands(src: &Aig, values: &mut [Option<Lit>], new: &mut Aig) {
    for var in src.and_vars() {
        let (fanin0, fanin1) = src.fanins(var);
        values[var.index()] =
            Some(new.append_and(copy_lit(values, fanin0), copy_lit(values, fanin1)));
    }
}

/// Port of Gia_ManDup (giaDup.c): copies every object in order.
pub fn dup(aig: &Aig) -> Aig {
    let mut new = Aig::new();
    let mut values = start_values(aig.num_vars());
    for index in 1..aig.num_vars() {
        let var = Var::from_index(index);
        values[index] = Some(match aig.node(var) {
            Node::Ci { .. } => new.add_ci(),
            Node::And { .. } => {
                let (fanin0, fanin1) = aig.fanins(var);
                new.append_and(copy_lit(&values, fanin0), copy_lit(&values, fanin1))
            }
            Node::Const => unreachable!("var 0 is the only constant"),
        });
    }
    for &co in aig.cos() {
        new.add_co(copy_lit(&values, co));
    }
    new
}

/// Port of Gia_ManDupNormalize (giaTim.c) with `fHashMapping = 0` on a combinational AIG:
/// CIs first in CI order, then ANDs in object order, then COs.
pub fn dup_normalize(aig: &Aig) -> Aig {
    let mut new = Aig::new();
    let mut values = start_values(aig.num_vars());
    for &ci in aig.cis() {
        values[ci.index()] = Some(new.add_ci());
    }
    copy_ands(aig, &mut values, &mut new);
    for &co in aig.cos() {
        new.add_co(copy_lit(&values, co));
    }
    new
}

/// Port of Gia_ManIsNormalized (giaTim.c) for the CI half: CIs occupy vars `1..=ci_num`.
/// COs are a separate list in [`Aig`], so they are always last.
pub fn is_normalized(aig: &Aig) -> bool {
    aig.cis()
        .iter()
        .enumerate()
        .all(|(i, ci)| ci.index() == i + 1)
}

/// Port of Gia_ManDupMoveLast (giaTim.c): moves the last `n_items` CIs to position `insert`
/// and places all CIs before the ANDs.
pub fn dup_move_last(aig: &Aig, insert: usize, n_items: usize) -> (Aig, Vec<Option<Lit>>) {
    let cis = aig.cis();
    let tail = cis.len() - n_items;
    let mut new = Aig::new();
    let mut values = start_values(aig.num_vars());
    for position in (0..insert).chain(tail..cis.len()).chain(insert..tail) {
        values[cis[position].index()] = Some(new.add_ci());
    }
    copy_ands(aig, &mut values, &mut new);
    for &co in aig.cos() {
        new.add_co(copy_lit(&values, co));
    }
    (new, values)
}

/// Port of Gia_ManDupOrderDfs_rec (giaDup.c): copies the cone of `root` in post-order, fanin 0
/// first.
fn dup_order_dfs(src: &Aig, values: &mut [Option<Lit>], new: &mut Aig, root: Var) {
    let mut stack = vec![Step::Enter(root)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(var) => {
                if values[var.index()].is_some() {
                    continue;
                }
                let (fanin0, fanin1) = src.fanins(var);
                stack.push(Step::Exit(var));
                stack.push(Step::Enter(fanin1.var()));
                stack.push(Step::Enter(fanin0.var()));
            }
            Step::Exit(var) => {
                let (fanin0, fanin1) = src.fanins(var);
                values[var.index()] =
                    Some(new.append_and(copy_lit(values, fanin0), copy_lit(values, fanin1)));
            }
        }
    }
}

/// Port of Gia_ManDupSelectedOutputs (giaDup.c): every CI, then the cones of `outputs` in DFS
/// order, then one CO per selected output.
pub fn dup_selected_outputs(aig: &Aig, outputs: &[usize]) -> Aig {
    let mut new = Aig::new();
    let mut values = start_values(aig.num_vars());
    for &ci in aig.cis() {
        values[ci.index()] = Some(new.add_ci());
    }
    for &out in outputs {
        dup_order_dfs(aig, &mut values, &mut new, aig.cos()[out].var());
    }
    for &out in outputs {
        new.add_co(copy_lit(&values, aig.cos()[out]));
    }
    new
}

/// Port of Gia_ManDupPermFlop (giaDup.c): register `i` of the copy is register `perm[i]`.
/// Returns the var each old var became.
pub fn dup_perm_flop(seq: &SeqAig, perm: &[usize]) -> (SeqAig, Vec<Var>) {
    assert_eq!(
        perm.len(),
        seq.num_regs(),
        "a permutation of every register"
    );
    let src = seq.aig();
    let mut new = Aig::new();
    let mut values = start_values(src.num_vars());
    for &pi in seq.pis() {
        values[pi.index()] = Some(new.add_ci());
    }
    for &reg in perm {
        values[seq.ro(reg).index()] = Some(new.add_ci());
    }
    copy_ands(src, &mut values, &mut new);
    for &po in seq.pos() {
        new.add_co(copy_lit(&values, po));
    }
    for &reg in perm {
        new.add_co(copy_lit(&values, seq.ri(reg)));
    }
    let vars = values
        .into_iter()
        .map(|lit| {
            let lit = lit.expect("Gia_ManDupPermFlop copies every object");
            assert!(!lit.is_complemented(), "copies are positive literals");
            lit.var()
        })
        .collect();
    (SeqAig::new(new, seq.num_regs()), vars)
}

/// Port of Gia_ManDupRemapEquiv (giaDup.c) with `Gia_ManDeriveNexts`: the classes of `classes`
/// moved onto the target AIG through `map` (source var to target var), each class re-sorted.
pub fn dup_remap_equiv(
    classes: &EquivClasses,
    map: &[Var],
    target_num_vars: usize,
) -> EquivClasses {
    let mut remapped = EquivClasses::new(target_num_vars);
    assert_eq!(
        map.len(),
        classes.num_vars(),
        "one target var per source var"
    );
    for (index, &target) in map.iter().enumerate().skip(1) {
        if classes.is_const(Var::from_index(index)) {
            remapped.set_repr(target, Repr::Const);
        }
    }
    for head in classes.heads() {
        let mut members: Vec<Var> = classes
            .class_members(head)
            .into_iter()
            .map(|var| map[var.index()])
            .collect();
        members.sort_unstable();
        members.dedup();
        assert!(members.len() > 1, "a remapped class keeps two members");
        remapped.create_class(&members);
    }
    remapped
}
