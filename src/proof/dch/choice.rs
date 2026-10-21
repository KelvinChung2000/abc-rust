//! Construction of the choice AIG from proved representatives (dchChoice.c) and its DFS
//! reordering (aigDup.c).

use crate::aig::equiv::Representatives;
use crate::aig::{Aig, Lit, Node, Var};

use super::strash::StrashAig;
use super::traverse::{Dfs, TravIds, run_dfs};

/// Strashed AIG with choice chains (`pEquivs`): `equiv[v]` is the next member after `v`.
#[derive(Clone, Debug)]
pub(crate) struct ChoiceNetwork {
    pub aig: StrashAig,
    pub equiv: Vec<Option<Var>>,
}

impl ChoiceNetwork {
    pub fn equiv(&self, var: Var) -> Option<Var> {
        self.equiv.get(var.index()).copied().flatten()
    }
}

fn not_cond(lit: Lit, complement: bool) -> Lit {
    if complement { !lit } else { lit }
}

/// Dch_DeriveChoiceAigInt state: the new AIG with its representatives (`pReprs`) and chains.
struct Derivation {
    aig: StrashAig,
    repr: Vec<Option<Var>>,
    equiv: Vec<Option<Var>>,
    trav: TravIds,
    in_chain: Vec<bool>,
}

impl Derivation {
    fn grow(&mut self) {
        let n = self.aig.num_vars();
        if self.repr.len() < n {
            self.repr.resize(n, None);
            self.equiv.resize(n, None);
            self.in_chain.resize(n, false);
        }
        self.trav.ensure(n);
    }

    /// Aig_ObjGetRepr (dchChoice.c).
    fn get_repr(&self, lit: Lit) -> Lit {
        match self.repr.get(lit.var().index()).copied().flatten() {
            Some(repr) => Lit::new(
                repr,
                self.aig.phase(lit.var()) ^ self.aig.phase(repr) ^ lit.is_complemented(),
            ),
            None => lit,
        }
    }

    /// Port of Dch_ObjCheckTfi (dchChoice.c): whether the TFI of `obj`, through fanins and
    /// choice chains, reaches a member of the chain starting at `repr`.
    fn check_tfi(&mut self, obj: Var, repr: Var) -> bool {
        let chain: Vec<Var> =
            std::iter::successors(Some(repr), |&var| self.equiv[var.index()]).collect();
        for &var in &chain {
            self.in_chain[var.index()] = true;
        }
        self.trav.increment();
        let mut found = false;
        let mut stack = vec![obj];
        while let Some(var) = stack.pop() {
            if self.aig.is_ci(var) {
                continue;
            }
            if self.in_chain[var.index()] {
                found = true;
                break;
            }
            if self.trav.is_current(var) {
                continue;
            }
            self.trav.set_current(var);
            if let Some(next) = self.equiv[var.index()] {
                stack.push(next);
            }
            if let Some((f0, f1)) = self.aig.fanins(var) {
                stack.push(f1.var());
                stack.push(f0.var());
            }
        }
        for &var in &chain {
            self.in_chain[var.index()] = false;
        }
        found
    }

    /// Dch_ObjMarkTfi_rec (dchChoice.c): marks the TFI of `root` and reports whether it reaches
    /// a CI not marked by the previous traversal.
    fn mark_tfi(&mut self, root: Var) -> bool {
        let mut new_support = false;
        let mut stack = vec![root];
        while let Some(var) = stack.pop() {
            if self.trav.is_current(var) {
                continue;
            }
            if self.aig.is_ci(var) {
                new_support |= !self.trav.is_previous(var);
                self.trav.set_current(var);
                continue;
            }
            self.trav.set_current(var);
            if let Some((f0, f1)) = self.aig.fanins(var) {
                stack.push(f1.var());
                stack.push(f0.var());
            }
        }
        new_support
    }

    /// Port of Dch_ObjCheckSuppRed (dchChoice.c): whether the structural supports differ.
    fn supports_differ(&mut self, obj: Var, repr: Var) -> bool {
        self.trav.increment();
        self.mark_tfi(repr);
        self.trav.increment();
        if self.mark_tfi(obj) {
            return true;
        }
        self.trav.increment();
        self.mark_tfi(repr)
    }
}

/// Port of Dch_DeriveChoiceAigInt and Dch_DeriveChoiceAigNode (dchChoice.c).
fn derive_choice_network(
    total: &Aig,
    reprs: &Representatives,
    skip_redundant_support: bool,
) -> ChoiceNetwork {
    let mut d = Derivation {
        aig: StrashAig::new(),
        repr: Vec::new(),
        equiv: Vec::new(),
        trav: TravIds::new(0),
        in_chain: Vec::new(),
    };
    let mut copy: Vec<Option<Lit>> = vec![None; total.num_vars()];
    copy[Var::CONST.index()] = Some(Lit::FALSE);
    for &ci in total.cis() {
        copy[ci.index()] = Some(d.aig.add_ci());
    }
    d.grow();
    let map = |copy: &[Option<Lit>], lit: Lit| {
        let base = copy[lit.var().index()].expect("fanin copied before its fanout");
        not_cond(base, lit.is_complemented())
    };
    for var in total.and_vars() {
        let repr = reprs.lit(var);
        if let Some(repr) = repr
            && (repr.var() == Var::CONST || total.is_ci(repr.var()))
        {
            copy[var.index()] = Some(map(&copy, repr));
            continue;
        }
        let Node::And { fanin0, fanin1 } = total.node(var) else {
            unreachable!("and_vars yields ANDs")
        };
        let a = d.get_repr(map(&copy, fanin0));
        let b = d.get_repr(map(&copy, fanin1));
        let mut new = d.aig.and(a, b);
        d.grow();
        loop {
            let next = d.get_repr(new);
            if next == new {
                break;
            }
            new = next;
        }
        copy[var.index()] = Some(new);
        let Some(repr) = repr else {
            continue;
        };
        debug_assert!(repr.var() < var && total.is_and(repr.var()));
        let obj_new = new.var();
        let repr_new = copy[repr.var().index()]
            .expect("representative copied before its member")
            .var();
        if repr_new >= obj_new {
            continue;
        }
        d.repr[obj_new.index()] = Some(repr_new);
        if d.aig.refs(obj_new) > 0 {
            continue;
        }
        if d.check_tfi(obj_new, repr_new) {
            continue;
        }
        if skip_redundant_support && d.supports_differ(obj_new, repr_new) {
            continue;
        }
        let mut tail = repr_new;
        while let Some(next) = d.equiv[tail.index()] {
            tail = next;
        }
        d.equiv[tail.index()] = Some(obj_new);
    }
    for &co in total.cos() {
        let driver = d.get_repr(map(&copy, co));
        d.aig.add_co(driver);
    }
    ChoiceNetwork {
        aig: d.aig,
        equiv: d.equiv,
    }
}

/// Aig_ManDupDfs_rec (aigDup.c) with choices: visits the next chain member, then fanin0, then
/// fanin1, and strashes on exit.
struct DupDfs<'a> {
    source: &'a ChoiceNetwork,
    target: StrashAig,
    equiv: Vec<Option<Var>>,
    copy: Vec<Option<Lit>>,
}

impl DupDfs<'_> {
    fn map(&self, lit: Lit) -> Lit {
        let base = self.copy[lit.var().index()].expect("fanin copied before its fanout");
        not_cond(base, lit.is_complemented())
    }
}

impl Dfs for DupDfs<'_> {
    fn enter(&mut self, var: Var) -> bool {
        self.copy[var.index()].is_none()
    }

    fn children(&self, var: Var) -> [Option<Var>; 3] {
        let (f0, f1) = self
            .source
            .aig
            .fanins(var)
            .expect("constant and CIs are copied up front");
        [self.source.equiv(var), Some(f0.var()), Some(f1.var())]
    }

    fn exit(&mut self, var: Var) {
        let (f0, f1) = self.source.aig.fanins(var).expect("only ANDs are expanded");
        let new = self.target.and(self.map(f0), self.map(f1));
        if let Some(next) = self.source.equiv(var) {
            let next_new = self.copy[next.index()]
                .expect("chain member copied first")
                .var();
            assert!(
                next_new < new.var(),
                "choice member {next_new:?} does not precede its node {:?}",
                new.var()
            );
            if self.equiv.len() <= new.var().index() {
                self.equiv.resize(new.var().index() + 1, None);
            }
            self.equiv[new.var().index()] = Some(next_new);
        }
        self.copy[var.index()] = Some(new);
    }
}

/// Port of Aig_ManDupDfs (aigDup.c) on a choice AIG. Also stands for Aig_ManDupDfsGuided in
/// Dar_ManChoiceNew, whose guide (Aig_ManOrderPios) lists all CIs then all COs in order, which
/// is the order used here.
pub(crate) fn dup_dfs(source: &ChoiceNetwork) -> ChoiceNetwork {
    let mut state = DupDfs {
        source,
        target: StrashAig::new(),
        equiv: Vec::new(),
        copy: vec![None; source.aig.num_vars()],
    };
    state.copy[Var::CONST.index()] = Some(Lit::FALSE);
    for &ci in source.aig.cis() {
        state.copy[ci.index()] = Some(state.target.add_ci());
    }
    for &co in source.aig.cos() {
        run_dfs(&mut state, co.var());
        let driver = state.map(co);
        state.target.add_co(driver);
    }
    let mut equiv = state.equiv;
    equiv.resize(state.target.num_vars(), None);
    ChoiceNetwork {
        aig: state.target,
        equiv,
    }
}

/// Port of Dch_DeriveChoiceAig (dchChoice.c): derives choices, then reorders by DFS so every
/// chain member precedes the node that points to it.
pub(crate) fn derive_choice_aig(
    total: &Aig,
    reprs: &Representatives,
    skip_redundant_support: bool,
) -> ChoiceNetwork {
    dup_dfs(&derive_choice_network(total, reprs, skip_redundant_support))
}
