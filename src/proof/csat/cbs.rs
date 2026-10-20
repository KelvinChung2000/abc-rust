//! Port of ABC's circuit-based SAT solver `giaCSat.c` (`Cbs_*`).
//!
//! The solver assigns a root literal to 1 and justifies it on the AIG itself: implications run
//! from an assigned AND to its fanins, ANDs assigned 0 with both fanins free wait in a
//! justification queue, and decisions pick the queued AND with the highest var. Conflicts are
//! analysed into clauses over the trail, which give non-chronological backtracking. A query
//! gives up when the number of resolved conflicts exceeds the conflict limit or the
//! justification frontier exceeds the frontier limit.

use super::{CiValue, CoOutcome};
use crate::aig::{Aig, Lit, Node, Var};

/// Solver limits. `Default` equals ABC's `Cbs_SetDefaultParams`.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct CbsParams {
    /// Max number of resolved conflicts per query (`nBTLimit`).
    pub conflict_limit: u32,
    /// Max size of the justification frontier per query (`nJustLimit`).
    pub just_limit: usize,
}

impl Default for CbsParams {
    /// Port of Cbs_SetDefaultParams (giaCSat.c).
    fn default() -> Self {
        CbsParams {
            conflict_limit: 1000,
            just_limit: 100,
        }
    }
}

/// Decision level. The root assignment sits at level 0.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Level(u32);

impl Level {
    const ROOT: Level = Level(0);

    fn next(self) -> Level {
        Level(self.0 + 1)
    }
}

/// Handle of a learnt clause in [`ClauseStore`]; never 0, which ABC uses for "no conflict".
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct ClauseId(usize);

/// Why a var got its value (`vLevReas` reason offsets in ABC).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Reason {
    /// Root assignment or decision: no antecedent.
    Decision,
    /// Fanin implied by its fanout AND being 1.
    Fanout(Var),
    /// Fanin implied 0 by its fanout AND being 0 while the sibling fanin is 1.
    FanoutAndSibling { fanout: Var, sibling: Var },
}

#[derive(Copy, Clone, Debug)]
struct Assignment {
    value: bool,
    trail_pos: usize,
}

#[derive(Copy, Clone, Debug)]
struct TrailEntry {
    var: Var,
    level: Level,
    reason: Reason,
}

/// ANDs assigned 0 whose fanins are both free (`pJust`). Live entries are `nodes[head..]`.
#[derive(Debug, Default)]
struct JustQueue {
    nodes: Vec<Var>,
    head: usize,
}

impl JustQueue {
    fn is_empty(&self) -> bool {
        self.head == self.nodes.len()
    }

    fn live_len(&self) -> usize {
        self.nodes.len() - self.head
    }

    /// Port of Cbs_QueStore (giaCSat.c): appends a working copy of the live entries.
    fn store(&mut self) -> (usize, usize) {
        let saved = (self.head, self.nodes.len());
        self.nodes.extend_from_within(saved.0..saved.1);
        self.head = saved.1;
        saved
    }

    /// Port of Cbs_QueRestore (giaCSat.c).
    fn restore(&mut self, (head, tail): (usize, usize)) {
        assert!(
            self.nodes.len() >= tail,
            "Cbs justification queue shrank below a saved region ({} < {tail})",
            self.nodes.len()
        );
        self.head = head;
        self.nodes.truncate(tail);
    }

    fn reset(&mut self) {
        self.nodes.clear();
        self.head = 0;
    }
}

/// Learnt clauses stored back to back (`pClauses`). A clause at handle `h` is
/// `lits[h] = Some(level var without reason)`, then its lower-level vars, then `None`.
/// Slot 0 is never a clause. `lits[head..]` is the clause under construction.
#[derive(Debug)]
struct ClauseStore {
    lits: Vec<Option<Var>>,
    head: usize,
}

impl ClauseStore {
    fn new() -> ClauseStore {
        ClauseStore {
            lits: vec![None],
            head: 1,
        }
    }

    fn is_empty(&self) -> bool {
        self.head == self.lits.len()
    }

    /// Port of Cbs_QueFinish (giaCSat.c).
    fn finish(&mut self) -> ClauseId {
        assert!(self.head < self.lits.len(), "Cbs finishing an empty clause");
        let clause = ClauseId(self.head);
        self.lits.push(None);
        self.head = self.lits.len();
        clause
    }

    fn first(&self, clause: ClauseId) -> Var {
        self.lits[clause.0].expect("Cbs learnt clause without a leading var")
    }

    fn reset(&mut self) {
        self.lits.truncate(1);
        self.head = 1;
    }
}

/// Circuit-based SAT solver over one AIG (`Cbs_Man_t`), reusable across root literals.
#[derive(Debug)]
pub struct CbsSolver<'a> {
    aig: &'a Aig,
    params: CbsParams,
    /// Fanout counts as made by `Gia_ManCreateRefs`.
    refs: Vec<u32>,
    assignment: Vec<Option<Assignment>>,
    /// Assignment trail (`pProp`); `trail[prop_head..]` is still to be propagated.
    trail: Vec<TrailEntry>,
    prop_head: usize,
    just: JustQueue,
    clauses: ClauseStore,
    /// Marks vars already visited during conflict analysis (ABC clears `fMark0` instead).
    seen: Vec<bool>,
    seen_vars: Vec<Var>,
    /// Resolved conflicts in the current query (`nBTThis`).
    conflicts: u32,
    /// Max justification frontier in the current query (`nJustThis`).
    max_frontier: usize,
}

impl<'a> CbsSolver<'a> {
    /// Port of Cbs_ManAlloc (giaCSat.c) together with the AIG preparation of
    /// Cbs_ManSolveMiterNcOutVals (refs, cleared marks and trail ids).
    pub fn new(aig: &'a Aig, params: CbsParams) -> CbsSolver<'a> {
        CbsSolver {
            aig,
            params,
            refs: aig.fanout_counts(),
            assignment: vec![None; aig.num_vars()],
            trail: Vec::new(),
            prop_head: 0,
            just: JustQueue::default(),
            clauses: ClauseStore::new(),
            seen: vec![false; aig.num_vars()],
            seen_vars: Vec::new(),
            conflicts: 0,
            max_frontier: 0,
        }
    }

    /// Port of Cbs_ManSolve (giaCSat.c) with the model read-out of Cbs_ManSaveModel.
    ///
    /// Decides whether `root` can be 1. A counter-example lists the CIs in trail order.
    ///
    /// # Panics
    /// If `root` is a constant literal or the AIG has an AND with a constant fanin; ABC asserts
    /// that every assigned object is a CI or an AND.
    pub fn solve(&mut self, root: Lit) -> CoOutcome {
        assert!(
            self.prop_head == 0 && self.trail.is_empty(),
            "Cbs trail not empty at query start"
        );
        assert!(
            self.just.head == 0 && self.just.nodes.is_empty(),
            "Cbs justification queue not empty at query start"
        );
        assert!(
            self.clauses.head == 1 && self.clauses.lits.len() == 1,
            "Cbs clause store not empty at query start"
        );
        self.conflicts = 0;
        self.max_frontier = 0;
        self.assign(root, Level::ROOT, Reason::Decision);
        let model = if self.solve_rec(Level::ROOT).is_none() && !self.out_of_limits() {
            Some(self.save_model())
        } else {
            None
        };
        self.cancel_until(0);
        self.just.reset();
        self.clauses.reset();
        if self.out_of_limits() {
            return CoOutcome::Undecided;
        }
        match model {
            Some(model) => CoOutcome::Disproved(model),
            None => CoOutcome::Proved,
        }
    }

    /// Port of Cbs_ManCheckLimits (giaCSat.c).
    fn out_of_limits(&self) -> bool {
        self.max_frontier > self.params.just_limit || self.conflicts > self.params.conflict_limit
    }

    /// Port of Cbs_ManSaveModel (giaCSat.c).
    fn save_model(&self) -> Vec<CiValue> {
        self.trail
            .iter()
            .filter_map(|entry| match self.aig.node(entry.var) {
                Node::Ci { position } => Some(CiValue {
                    ci: position,
                    value: self.value(entry.var),
                }),
                Node::And { .. } => None,
                Node::Const => panic!("Cbs trail holds the constant node"),
            })
            .collect()
    }

    fn value(&self, var: Var) -> bool {
        self.assignment[var.index()]
            .unwrap_or_else(|| panic!("Cbs reading the value of unassigned {var:?}"))
            .value
    }

    /// Port of Cbs_VarFanin0Value / Cbs_VarFanin1Value (giaCSat.c); `None` is ABC's value 2.
    fn lit_value(&self, lit: Lit) -> Option<bool> {
        self.assignment[lit.var().index()].map(|a| a.value ^ lit.is_complemented())
    }

    fn is_assigned(&self, var: Var) -> bool {
        self.assignment[var.index()].is_some()
    }

    fn entry(&self, var: Var) -> &TrailEntry {
        let assignment = self.assignment[var.index()]
            .unwrap_or_else(|| panic!("Cbs reading the trail entry of unassigned {var:?}"));
        &self.trail[assignment.trail_pos]
    }

    fn fanins(&self, var: Var) -> (Lit, Lit) {
        match self.aig.node(var) {
            Node::And { fanin0, fanin1 } => (fanin0, fanin1),
            node => panic!("Cbs expected an AND at {var:?}, found {node:?}"),
        }
    }

    /// Port of Cbs_VarIsJust (giaCSat.c).
    fn needs_justification(&self, var: Var) -> bool {
        match self.aig.node(var) {
            Node::And { fanin0, fanin1 } => {
                !self.is_assigned(fanin0.var()) && !self.is_assigned(fanin1.var())
            }
            Node::Ci { .. } | Node::Const => false,
        }
    }

    /// Port of Cbs_ManDecideHighest (giaCSat.c).
    fn decide_highest(&self) -> Var {
        self.just.nodes[self.just.head..]
            .iter()
            .copied()
            .max()
            .expect("Cbs deciding on an empty justification queue")
    }

    /// Port of Cbs_ManCancelUntil (giaCSat.c).
    fn cancel_until(&mut self, bound: usize) {
        assert!(
            bound <= self.trail.len(),
            "Cbs cancelling to {bound} beyond trail length {}",
            self.trail.len()
        );
        for entry in &self.trail[bound..] {
            self.assignment[entry.var.index()] = None;
        }
        self.trail.truncate(bound);
        self.prop_head = bound;
    }

    /// Port of Cbs_ManAssign (giaCSat.c): makes `lit` true.
    fn assign(&mut self, lit: Lit, level: Level, reason: Reason) {
        let var = lit.var();
        assert!(
            self.aig.is_and(var) || self.aig.is_ci(var),
            "Cbs assigning {var:?}, which is neither a CI nor an AND"
        );
        assert!(!self.is_assigned(var), "Cbs assigning {var:?} twice");
        self.assignment[var.index()] = Some(Assignment {
            value: !lit.is_complemented(),
            trail_pos: self.trail.len(),
        });
        self.trail.push(TrailEntry { var, level, reason });
    }

    /// Port of Cbs_ManDeriveReason (giaCSat.c): turns the clause under construction into one
    /// whose vars are below `level`, plus the reason-free var of `level` in the leading slot.
    fn derive_reason(&mut self, level: Level) {
        let head = self.clauses.head;
        assert!(
            self.clauses.lits[head].is_none(),
            "Cbs clause under construction has a filled leading slot"
        );
        assert!(
            head + 1 < self.clauses.lits.len(),
            "Cbs clause under construction has no vars"
        );
        self.seen_vars.clear();
        let mut kept = head + 1;
        let mut i = head + 1;
        while i < self.clauses.lits.len() {
            let var = self.clauses.lits[i].expect("Cbs clause terminator inside a clause");
            i += 1;
            if self.seen[var.index()] {
                continue;
            }
            self.seen[var.index()] = true;
            self.seen_vars.push(var);
            let entry = *self.entry(var);
            if entry.level < level {
                self.clauses.lits[kept] = Some(var);
                kept += 1;
                continue;
            }
            assert_eq!(
                entry.level, level,
                "Cbs conflict analysis met {var:?} above the analysed level"
            );
            match entry.reason {
                Reason::Decision => self.clauses.lits[head] = Some(var),
                Reason::Fanout(fanout) => self.clauses.lits.push(Some(fanout)),
                Reason::FanoutAndSibling { fanout, sibling } => {
                    self.clauses.lits.push(Some(fanout));
                    self.clauses.lits.push(Some(sibling));
                }
            }
        }
        assert!(
            self.clauses.lits[head].is_some(),
            "Cbs conflict analysis found no reason-free var at {level:?}"
        );
        self.clauses.lits.truncate(kept);
        for &var in &self.seen_vars {
            self.seen[var.index()] = false;
        }
    }

    /// Port of Cbs_ManAnalyze (giaCSat.c).
    fn analyze(&mut self, level: Level, var: Var, fan0: Var, fan1: Option<Var>) -> ClauseId {
        assert!(self.is_assigned(var), "Cbs analysing unassigned {var:?}");
        assert!(self.is_assigned(fan0), "Cbs analysing unassigned {fan0:?}");
        assert!(
            fan1.is_none_or(|fan1| self.is_assigned(fan1)),
            "Cbs analysing unassigned {fan1:?}"
        );
        assert!(self.clauses.is_empty(), "Cbs clause store busy in analysis");
        self.clauses.lits.push(None);
        self.clauses.lits.push(Some(var));
        self.clauses.lits.push(Some(fan0));
        if let Some(fan1) = fan1 {
            self.clauses.lits.push(Some(fan1));
        }
        self.derive_reason(level);
        self.clauses.finish()
    }

    /// Port of Cbs_ManResolve (giaCSat.c).
    fn resolve(&mut self, clause0: ClauseId, clause1: ClauseId) -> ClauseId {
        assert_eq!(
            self.clauses.first(clause0),
            self.clauses.first(clause1),
            "Cbs resolving clauses on different vars"
        );
        assert!(
            self.clauses.is_empty(),
            "Cbs clause store busy in resolution"
        );
        self.clauses.lits.push(None);
        let mut level_max: Option<Level> = None;
        for clause in [clause0, clause1] {
            let mut i = clause.0 + 1;
            while let Some(var) = self.clauses.lits[i] {
                i += 1;
                if self.seen[var.index()] {
                    continue;
                }
                self.seen[var.index()] = true;
                self.clauses.lits.push(Some(var));
                let level = self.entry(var).level;
                level_max = Some(level_max.map_or(level, |max| max.max(level)));
            }
        }
        for i in self.clauses.head + 1..self.clauses.lits.len() {
            let var = self.clauses.lits[i].expect("Cbs terminator inside a resolvent");
            self.seen[var.index()] = false;
        }
        let level_max = level_max.expect("Cbs resolvent of two unit clauses is empty");
        self.derive_reason(level_max);
        self.clauses.finish()
    }

    /// Port of Cbs_ManPropagateOne (giaCSat.c).
    fn propagate_one(&mut self, var: Var, level: Level) -> Option<ClauseId> {
        let (fanin0, fanin1) = match self.aig.node(var) {
            Node::Ci { .. } => return None,
            Node::And { fanin0, fanin1 } => (fanin0, fanin1),
            Node::Const => panic!("Cbs propagating the constant node"),
        };
        let value0 = self.lit_value(fanin0);
        let value1 = self.lit_value(fanin1);
        if self.value(var) {
            if value0 == Some(false) || value1 == Some(false) {
                let clause = match (value0, value1) {
                    (Some(false), Some(false)) => {
                        self.analyze(level, var, fanin0.var(), Some(fanin1.var()))
                    }
                    (Some(false), _) => self.analyze(level, var, fanin0.var(), None),
                    _ => self.analyze(level, var, fanin1.var(), None),
                };
                return Some(clause);
            }
            if value0.is_none() {
                self.assign(fanin0, level, Reason::Fanout(var));
            }
            if value1.is_none() {
                self.assign(fanin1, level, Reason::Fanout(var));
            }
            return None;
        }
        if value0 == Some(false) || value1 == Some(false) {
            return None;
        }
        if value0 == Some(true) && value1 == Some(true) {
            return Some(self.analyze(level, var, fanin0.var(), Some(fanin1.var())));
        }
        if value0 == Some(true) || value1 == Some(true) {
            self.imply_free_fanin_zero(var, (fanin0, value0), (fanin1, value1), level);
            return None;
        }
        debug_assert!(
            !self.just.nodes[self.just.head..].contains(&var),
            "Cbs justification queue already holds {var:?}"
        );
        self.just.nodes.push(var);
        None
    }

    /// Shared tail of Cbs_ManPropagateOne / Cbs_ManPropagateTwo (giaCSat.c): an AND at 0 with
    /// one fanin at 1 forces the free fanin to 0.
    fn imply_free_fanin_zero(
        &mut self,
        var: Var,
        (fanin0, value0): (Lit, Option<bool>),
        (fanin1, value1): (Lit, Option<bool>),
        level: Level,
    ) {
        if value0.is_none() {
            let reason = Reason::FanoutAndSibling {
                fanout: var,
                sibling: fanin1.var(),
            };
            self.assign(!fanin0, level, reason);
        }
        if value1.is_none() {
            let reason = Reason::FanoutAndSibling {
                fanout: var,
                sibling: fanin0.var(),
            };
            self.assign(!fanin1, level, reason);
        }
    }

    /// Port of Cbs_ManPropagateTwo (giaCSat.c).
    fn propagate_two(&mut self, var: Var, level: Level) -> Option<ClauseId> {
        assert!(!self.value(var), "Cbs justification node {var:?} is not 0");
        let (fanin0, fanin1) = self.fanins(var);
        let value0 = self.lit_value(fanin0);
        let value1 = self.lit_value(fanin1);
        if value0 == Some(false) || value1 == Some(false) {
            return None;
        }
        if value0 == Some(true) && value1 == Some(true) {
            return Some(self.analyze(level, var, fanin0.var(), Some(fanin1.var())));
        }
        assert!(
            value0 == Some(true) || value1 == Some(true),
            "Cbs justification node {var:?} left the queue with both fanins free"
        );
        self.imply_free_fanin_zero(var, (fanin0, value0), (fanin1, value1), level);
        None
    }

    /// Port of Cbs_ManPropagate (giaCSat.c).
    fn propagate(&mut self, level: Level) -> Option<ClauseId> {
        loop {
            let mut i = self.prop_head;
            while i < self.trail.len() {
                let var = self.trail[i].var;
                if let Some(clause) = self.propagate_one(var, level) {
                    return Some(clause);
                }
                i += 1;
            }
            self.prop_head = self.trail.len();
            let mut kept = self.just.head;
            for i in self.just.head..self.just.nodes.len() {
                let var = self.just.nodes[i];
                if self.needs_justification(var) {
                    self.just.nodes[kept] = var;
                    kept += 1;
                } else if let Some(clause) = self.propagate_two(var, level) {
                    return Some(clause);
                }
            }
            if kept == self.just.nodes.len() {
                return None;
            }
            self.just.nodes.truncate(kept);
        }
    }

    /// Port of Cbs_ManSolve_rec (giaCSat.c). Returns the learnt clause if the current
    /// assignment is contradictory, `None` if it is satisfied or a limit is hit.
    fn solve_rec(&mut self, level: Level) -> Option<ClauseId> {
        assert!(
            self.prop_head < self.trail.len(),
            "Cbs search entered with nothing to propagate"
        );
        if let Some(clause) = self.propagate(level) {
            return Some(clause);
        }
        if self.just.is_empty() {
            return None;
        }
        self.max_frontier = self.max_frontier.max(self.just.live_len());
        if self.out_of_limits() {
            return None;
        }
        let prop_head = self.prop_head;
        let saved_just = self.just.store();
        let var = self.decide_highest();
        assert!(
            self.needs_justification(var),
            "Cbs decision {var:?} is already justified"
        );
        let (fanin0, fanin1) = self.fanins(var);
        let decision = if self.refs[fanin0.var().index()] > self.refs[fanin1.var().index()] {
            !fanin0
        } else {
            !fanin1
        };
        self.assign(decision, level.next(), Reason::Decision);
        let learnt0 = self.solve_rec(level.next())?;
        if self.clauses.first(learnt0) != decision.var() {
            return Some(learnt0);
        }
        self.cancel_until(prop_head);
        self.just.restore(saved_just);
        self.assign(!decision, level.next(), Reason::Decision);
        let learnt1 = self.solve_rec(level.next())?;
        if self.clauses.first(learnt1) != decision.var() {
            return Some(learnt1);
        }
        let clause = self.resolve(learnt0, learnt1);
        self.conflicts += 1;
        Some(clause)
    }
}

/// Port of Cbs_ManSolveMiterNc (giaCSat.c) without CEX-store packing: one outcome per CO.
pub fn solve_miter_nc(miter: &Aig, conflict_limit: u32) -> Vec<CoOutcome> {
    let params = CbsParams {
        conflict_limit,
        ..CbsParams::default()
    };
    let mut solver = CbsSolver::new(miter, params);
    miter
        .cos()
        .iter()
        .map(|&co| {
            if co.var() == Var::CONST {
                if co.is_complemented() {
                    CoOutcome::Disproved(Vec::new())
                } else {
                    CoOutcome::Proved
                }
            } else {
                solver.solve(co)
            }
        })
        .collect()
}
