//! The choice network handed to `&if`, in GIA's sibling layout (giaAig.c, giaEquiv.c).

use crate::aig::{Aig, Lit, Var};

use super::DchError;
use super::choice::ChoiceNetwork;
use super::traverse::{Dfs, run_dfs};

/// An AIG with structural choices, laid out as ABC's `Gia_Man_t` with `pSibls` after `&dch`.
///
/// A choice class is a chain `head -> s1 -> s2 -> ...` over [`ChoiceAig::next_choice`]. The
/// invariants, which `&if` (Gia_ManFromIfAig / If_ManCreateChoice) relies on:
///
/// 1. Every chain member is an AND. Ids strictly decrease along a chain, so the head is the
///    largest var of its class and every member precedes it in topological order.
/// 2. A var belongs to at most one chain; [`ChoiceAig::representative`] of each non-head member
///    is its head, and `None` for heads and vars outside any class. This is the reverse of the
///    usual GIA convention where the representative is the smallest var.
/// 3. Non-head members have no fanout: no AND fanin and no CO refers to them
///    (Gia_ManTestChoices). AND fanins and COs refer only to heads, non-members, CIs and the
///    constant, so `&if` marks heads as fanout drivers and attaches the chain there.
/// 4. Members are functionally equal to the head up to complement: with `phase(v)` the value of
///    `v` under the all-zero CI assignment, `v == head ^ (phase(v) ^ phase(head))`.
/// 5. No member's TFI, followed through fanins and chains, contains another member of its own
///    class, so expanding choices creates no combinational loop.
/// 6. AND fanins are stored with the smaller literal first, as Gia_ManAppendAnd does.
#[derive(Clone, Debug)]
pub struct ChoiceAig {
    aig: Aig,
    next_choice: Vec<Option<Var>>,
    representative: Vec<Option<Var>>,
}

impl ChoiceAig {
    pub fn aig(&self) -> &Aig {
        &self.aig
    }

    /// Next member of the chain through `var` (`Gia_ObjSibl`), a smaller var.
    pub fn next_choice(&self, var: Var) -> Option<Var> {
        self.next_choice[var.index()]
    }

    /// Head of the class of a non-head member (`Gia_ObjRepr` after
    /// Gia_ManDeriveReprsFromSibls).
    pub fn representative(&self, var: Var) -> Option<Var> {
        self.representative[var.index()]
    }

    /// Members after `head`, in chain order.
    pub fn choices(&self, head: Var) -> impl Iterator<Item = Var> + '_ {
        std::iter::successors(self.next_choice(head), |&var| self.next_choice(var))
    }

    /// Port of Gia_ManTestChoices (giaAig.c): fails if a chain member has fanout.
    pub fn check_member_fanouts(&self) -> Result<(), DchError> {
        let fanouts = self.aig.fanout_counts();
        for var in self.aig.and_vars() {
            if let Some(member) = self.next_choice(var)
                && fanouts[member.index()] > 0
            {
                return Err(DchError::ChoiceMemberHasFanout {
                    member,
                    fanouts: fanouts[member.index()],
                });
            }
        }
        Ok(())
    }
}

/// Gia_ManFromAigChoices_rec (giaAig.c): visits fanin0, fanin1, then the next chain member, and
/// appends the AND without hashing on exit.
struct FromAigChoices<'a> {
    source: &'a ChoiceNetwork,
    target: Aig,
    next_choice: Vec<Option<Var>>,
    copy: Vec<Option<Lit>>,
}

impl FromAigChoices<'_> {
    fn map(&self, lit: Lit) -> Lit {
        let base = self.copy[lit.var().index()].expect("fanin copied before its fanout");
        if lit.is_complemented() { !base } else { base }
    }
}

impl Dfs for FromAigChoices<'_> {
    fn enter(&mut self, var: Var) -> bool {
        self.copy[var.index()].is_none()
    }

    fn children(&self, var: Var) -> [Option<Var>; 3] {
        let (f0, f1) = self
            .source
            .aig
            .fanins(var)
            .expect("constant and CIs are copied up front");
        [Some(f0.var()), Some(f1.var()), self.source.equiv(var)]
    }

    fn exit(&mut self, var: Var) {
        let (f0, f1) = self.source.aig.fanins(var).expect("only ANDs are expanded");
        let (a, b) = (self.map(f0), self.map(f1));
        assert_ne!(a.var(), b.var(), "AND {var:?} has both fanins on one var");
        // Gia_ManAppendAnd stores the smaller literal as fanin0.
        let new = if a < b {
            self.target.add_and(a, b)
        } else {
            self.target.add_and(b, a)
        };
        if let Some(next) = self.source.equiv(var) {
            let next_new = self.copy[next.index()]
                .expect("chain member copied first")
                .var();
            assert!(next_new < new.var(), "choice member must precede its node");
            assert!(
                self.target.is_and(next_new),
                "choice member {next_new:?} is not an AND"
            );
            if self.next_choice.len() <= new.var().index() {
                self.next_choice.resize(new.var().index() + 1, None);
            }
            self.next_choice[new.var().index()] = Some(next_new);
        }
        self.copy[var.index()] = Some(new);
    }
}

/// Port of Gia_ManFromAigChoices (giaAig.c) with Gia_ManDeriveReprsFromSibls (giaEquiv.c).
pub(crate) fn from_aig_choices(source: &ChoiceNetwork) -> ChoiceAig {
    let mut state = FromAigChoices {
        source,
        target: Aig::new(),
        next_choice: Vec::new(),
        copy: vec![None; source.aig.num_vars()],
    };
    state.copy[Var::CONST.index()] = Some(Lit::FALSE);
    for &ci in source.aig.cis() {
        state.copy[ci.index()] = Some(state.target.add_ci());
    }
    for &co in source.aig.cos() {
        run_dfs(&mut state, co.var());
    }
    for &co in source.aig.cos() {
        let driver = state.map(co);
        state.target.add_co(driver);
    }
    let num_vars = state.target.num_vars();
    let mut next_choice = state.next_choice;
    next_choice.resize(num_vars, None);
    let mut representative: Vec<Option<Var>> = vec![None; num_vars];
    for index in 0..num_vars {
        if next_choice[index].is_none() || representative[index].is_some() {
            continue;
        }
        let head = Var::from_index(index);
        let mut member = next_choice[index];
        while let Some(var) = member {
            representative[var.index()] = Some(head);
            member = next_choice[var.index()];
        }
    }
    ChoiceAig {
        aig: state.target,
        next_choice,
        representative,
    }
}
