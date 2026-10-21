//! Lazy CNF of fraig nodes with supergates and MUX detection (dchCnf.c).
//!
//! Every SAT literal is polarity-flipped by the node's phase (`fPolarFlip`, always on in dch): a
//! SAT var holds `value ^ phase`, so the all-zero assignment satisfies every clause.

use crate::aig::{Lit, Var};
use crate::sat::{SatLit, SatSolver, SatVar};

use super::phased_strash::PhasedStrash;

/// SAT var of each fraig var, cleared when the solver is recycled (`pSatVars`).
#[derive(Clone, Debug, Default)]
pub(crate) struct SatVarMap {
    vars: Vec<Option<SatVar>>,
}

impl SatVarMap {
    pub fn get(&self, var: Var) -> Option<SatVar> {
        self.vars.get(var.index()).copied().flatten()
    }

    pub fn set(&mut self, var: Var, sat_var: SatVar) {
        if self.vars.len() <= var.index() {
            self.vars.resize(var.index() + 1, None);
        }
        self.vars[var.index()] = Some(sat_var);
    }

    pub fn clear(&mut self) {
        self.vars.clear();
    }

    fn expect(&self, var: Var) -> SatVar {
        self.get(var)
            .unwrap_or_else(|| panic!("fraig var {var:?} has no SAT var"))
    }
}

/// `toLitCond(SatNum(var), negated)` followed by the polarity flip.
pub(crate) fn sat_lit(fraig: &PhasedStrash, map: &SatVarMap, var: Var, negated: bool) -> SatLit {
    SatLit::new(map.expect(var), negated ^ fraig.phase(var))
}

fn add_clause<S: SatSolver>(solver: &mut S, lits: &[SatLit]) {
    assert!(
        solver.add_clause(lits),
        "dch CNF clause made the formula unsatisfiable"
    );
}

/// Port of Dch_AddClausesMux (dchCnf.c).
fn add_clauses_mux<S: SatSolver>(solver: &mut S, fraig: &PhasedStrash, map: &SatVarMap, node: Var) {
    let (control, then_lit, else_lit) = fraig.recognize_mux(node);
    let (i, t, e) = (control.var(), then_lit.var(), else_lit.var());
    let (comp_t, comp_e) = (then_lit.is_complemented(), else_lit.is_complemented());
    let lit = |var: Var, negated: bool| sat_lit(fraig, map, var, negated);
    // f = ITE(i, t, e)
    add_clause(solver, &[lit(i, true), lit(t, !comp_t), lit(node, false)]);
    add_clause(solver, &[lit(i, true), lit(t, comp_t), lit(node, true)]);
    add_clause(solver, &[lit(i, false), lit(e, !comp_e), lit(node, false)]);
    add_clause(solver, &[lit(i, false), lit(e, comp_e), lit(node, true)]);
    if t == e {
        return;
    }
    // t & e -> f and !t & !e -> !f
    add_clause(solver, &[lit(t, comp_t), lit(e, comp_e), lit(node, true)]);
    add_clause(
        solver,
        &[lit(t, !comp_t), lit(e, !comp_e), lit(node, false)],
    );
}

/// Port of Dch_AddClausesSuper (dchCnf.c).
fn add_clauses_super<S: SatSolver>(
    solver: &mut S,
    fraig: &PhasedStrash,
    map: &SatVarMap,
    node: Var,
    leaves: &[Lit],
) {
    let lit = |var: Var, negated: bool| sat_lit(fraig, map, var, negated);
    for &leaf in leaves {
        add_clause(
            solver,
            &[lit(leaf.var(), leaf.is_complemented()), lit(node, true)],
        );
    }
    let mut big: Vec<SatLit> = leaves
        .iter()
        .map(|leaf| lit(leaf.var(), !leaf.is_complemented()))
        .collect();
    big.push(lit(node, false));
    add_clause(solver, &big);
}

/// Port of Dch_CollectSuper (dchCnf.c) with `fUseMuxes = 1`: leaves of the multi-input AND
/// rooted at `root`, cut at complemented edges, CIs, multi-fanout nodes and MUXes.
fn collect_super(fraig: &PhasedStrash, root: Var) -> Vec<Lit> {
    let mut leaves: Vec<Lit> = Vec::new();
    let (f0, f1) = fraig.fanins(root).expect("supergate root is an AND");
    // Pending literals, last pushed is visited first, so fanin0 is pushed last.
    let mut stack = vec![f1, f0];
    while let Some(lit) = stack.pop() {
        let var = lit.var();
        if lit.is_complemented()
            || fraig.is_ci(var)
            || fraig.refs(var) > 1
            || fraig.is_mux_type(var)
        {
            if !leaves.contains(&lit) {
                leaves.push(lit);
            }
            continue;
        }
        let (c0, c1) = fraig
            .fanins(var)
            .expect("fraig ANDs have no constant fanins");
        stack.push(c1);
        stack.push(c0);
    }
    leaves
}

/// Port of Dch_ObjAddToFrontier (dchCnf.c).
fn add_to_frontier<S: SatSolver>(
    solver: &mut S,
    fraig: &PhasedStrash,
    map: &mut SatVarMap,
    var: Var,
    frontier: &mut Vec<Var>,
) {
    if map.get(var).is_some() || var == Var::CONST {
        return;
    }
    map.set(var, solver.new_var());
    if fraig.is_and(var) {
        frontier.push(var);
    }
}

/// Port of Dch_CnfNodeAddToSolver (dchCnf.c).
pub(crate) fn add_node_to_solver<S: SatSolver>(
    solver: &mut S,
    fraig: &PhasedStrash,
    map: &mut SatVarMap,
    root: Var,
) {
    if map.get(root).is_some() {
        return;
    }
    let mut frontier = Vec::new();
    add_to_frontier(solver, fraig, map, root, &mut frontier);
    let mut next = 0;
    while next < frontier.len() {
        let node = frontier[next];
        next += 1;
        if fraig.is_mux_type(node) {
            let (c0, c1) = fraig.fanins(node).expect("MUX is an AND");
            let (a0, a1) = fraig.fanins(c0.var()).expect("MUX child is an AND");
            let (b0, b1) = fraig.fanins(c1.var()).expect("MUX child is an AND");
            let mut fanins: Vec<Var> = Vec::with_capacity(4);
            for var in [a0.var(), b0.var(), a1.var(), b1.var()] {
                if !fanins.contains(&var) {
                    fanins.push(var);
                }
            }
            assert!(fanins.len() > 1, "MUX {node:?} has a single fanin var");
            for &var in &fanins {
                add_to_frontier(solver, fraig, map, var, &mut frontier);
            }
            add_clauses_mux(solver, fraig, map, node);
        } else {
            let leaves = collect_super(fraig, node);
            assert!(leaves.len() > 1, "supergate of {node:?} has one leaf");
            for leaf in &leaves {
                add_to_frontier(solver, fraig, map, leaf.var(), &mut frontier);
            }
            add_clauses_super(solver, fraig, map, node, &leaves);
        }
    }
}
