//! Conversion of the snapshot miter into the total AIG that dch sweeps (giaAig.c).

use crate::aig::dup::copy_lit;
use crate::aig::{Aig, Lit, Node, Var};

use super::DchError;
use super::phased_strash::PhasedStrash;
use super::traverse::{Dfs, run_dfs};

/// Gia_ManToAig_rec (giaAig.c): post-order over fanin0 then fanin1, strashing on exit.
struct ToAig<'a> {
    source: &'a Aig,
    target: PhasedStrash,
    copy: Vec<Option<Lit>>,
}

impl Dfs for ToAig<'_> {
    fn enter(&mut self, var: Var) -> bool {
        self.copy[var.index()].is_none()
    }

    fn children(&self, var: Var) -> [Option<Var>; 3] {
        match self.source.node(var) {
            Node::And { fanin0, fanin1 } => [Some(fanin0.var()), Some(fanin1.var()), None],
            Node::Const | Node::Ci { .. } => unreachable!("constant and CIs are copied up front"),
        }
    }

    fn exit(&mut self, var: Var) {
        let Node::And { fanin0, fanin1 } = self.source.node(var) else {
            unreachable!("only ANDs are expanded")
        };
        let lit = self
            .target
            .and(copy_lit(&self.copy, fanin0), copy_lit(&self.copy, fanin1));
        self.copy[var.index()] = Some(lit);
    }
}

/// Port of Gia_ManToAigSkip (giaAig.c): copies the miter in DFS order from every CO and keeps
/// only every `num_snapshots`-th CO, so the result has the COs of the first snapshot while the
/// logic of all snapshots stays as dangling nodes.
pub(crate) fn miter_to_total_aig(miter: &Aig, num_snapshots: usize) -> Result<Aig, DchError> {
    let outputs = miter.cos().len();
    if num_snapshots == 0 || !outputs.is_multiple_of(num_snapshots) {
        return Err(DchError::MiterOutputs {
            outputs,
            snapshots: num_snapshots,
        });
    }
    let mut state = ToAig {
        source: miter,
        target: PhasedStrash::new(),
        copy: vec![None; miter.num_vars()],
    };
    state.copy[Var::CONST.index()] = Some(Lit::FALSE);
    for &ci in miter.cis() {
        state.copy[ci.index()] = Some(state.target.add_ci());
    }
    for (index, &co) in miter.cos().iter().enumerate() {
        run_dfs(&mut state, co.var());
        if index % num_snapshots == 0 {
            let driver = copy_lit(&state.copy, co);
            state.target.add_co(driver);
        }
    }
    Ok(state.target.to_aig())
}
