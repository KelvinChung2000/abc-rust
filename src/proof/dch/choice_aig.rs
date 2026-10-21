//! Conversion of dch's choice network into the [`ChoiceAig`] handed to `&if` (giaAig.c).

use crate::aig::choice::ChoiceAig;
use crate::aig::{Aig, Lit, Var};

use super::DchError;
use super::choice::ChoiceNetwork;
use super::traverse::{Dfs, run_dfs};

/// Port of Gia_ManTestChoices (giaAig.c): fails if a chain member has fanout.
fn test_choices(aig: &Aig, next_choice: &[Option<Var>]) -> Result<(), DchError> {
    let fanouts = aig.fanout_counts();
    for var in aig.and_vars() {
        if let Some(member) = next_choice[var.index()]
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

/// Port of Gia_ManFromAigChoices (giaAig.c) followed by Gia_ManTestChoices.
pub(crate) fn from_aig_choices(source: &ChoiceNetwork) -> Result<ChoiceAig, DchError> {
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
    let mut next_choice = state.next_choice;
    next_choice.resize(state.target.num_vars(), None);
    test_choices(&state.target, &next_choice)?;
    Ok(ChoiceAig::new(state.target, next_choice)?)
}
