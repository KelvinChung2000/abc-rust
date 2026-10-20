//! Port of ABC's circuit-based SAT solver with learned clauses (`giaCTas.c`).
//!
//! The solver assigns values to AIG nodes directly: AND nodes propagate forward and backward, AND
//! nodes assigned 0 with both fanins unassigned wait in a justification queue, and the decision
//! picks the queued node with the highest var id. Conflicts are analysed into clauses over node
//! values; the learned clauses are watched and propagated, and live until the end of one
//! [`TasSolver::solve`] call.

use crate::aig::{Aig, Lit, Node, Var};

use super::{CiValue, CoOutcome};

/// Limits of one solve call (the parts of `Tas_Par_t` read on the `Tas_ManSolveMiterNc` path).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct TasParams {
    /// `nBTLimit`: the call gives up once more than this many decisions failed in both branches.
    pub conflict_limit: u32,
    /// `nJustLimit`: the call gives up once the justification frontier exceeds this size.
    pub justification_limit: u32,
}

impl Default for TasParams {
    /// Port of Tas_SetDefaultParams (giaCTas.c).
    fn default() -> TasParams {
        TasParams {
            conflict_limit: 2000,
            justification_limit: 2000,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct DecisionLevel(u32);

impl DecisionLevel {
    const ROOT: DecisionLevel = DecisionLevel(0);

    fn next(self) -> DecisionLevel {
        DecisionLevel(self.0 + 1)
    }
}

/// Index of a learned clause in the clause store.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct ClauseId(usize);

/// Position of a derived clause in the analysis queue (`hClause` in the C).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct AnalysisHandle(usize);

/// Why a var holds its value (the two reason slots of `vLevReas`).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Reason {
    /// A decision or the root assignment.
    Decision,
    /// Implied by an AND gate: `first` is the gate or fanout, `second` the other fanin if needed.
    Gate { first: Var, second: Option<Var> },
    /// Implied by a learned clause whose first literal is this var.
    Clause(ClauseId),
}

#[derive(Copy, Clone, Debug)]
struct Assigned {
    value: bool,
    trail_index: usize,
}

#[derive(Copy, Clone, Debug)]
struct TrailEntry {
    var: Var,
    level: DecisionLevel,
    reason: Reason,
}

#[derive(Clone, Debug)]
struct LearnedClause {
    /// Literals false under the assignment that produced the clause; `lits[0..2]` are watched.
    lits: Vec<Lit>,
    /// Next clause in the watch list of `lits[0]` and `lits[1]`.
    next: [Option<ClauseId>; 2],
}

/// A slot holding a watch-list link (`piPrev` in the C).
#[derive(Copy, Clone, Debug)]
enum WatchLink {
    Head(Lit),
    Next(ClauseId),
}

/// Port of Tas_Que_t (giaCTas.c): a window `[head, tail)` over a buffer whose entries past
/// `tail` stay in place, because store/restore depends on them.
#[derive(Clone, Debug)]
struct Queue<T> {
    data: Vec<T>,
    head: usize,
    tail: usize,
}

impl<T: Copy> Queue<T> {
    fn new(data: Vec<T>) -> Queue<T> {
        let len = data.len();
        Queue {
            data,
            head: len,
            tail: len,
        }
    }

    /// Port of Tas_QueIsEmpty (giaCTas.c).
    fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    /// Port of Tas_QuePush (giaCTas.c).
    fn push(&mut self, item: T) {
        if self.tail == self.data.len() {
            self.data.push(item);
        } else {
            self.data[self.tail] = item;
        }
        self.tail += 1;
    }

    /// Port of Tas_QueStore (giaCTas.c): copies the window past its end and moves onto the copy.
    fn store(&mut self) -> (usize, usize) {
        let (head, tail) = (self.head, self.tail);
        for i in head..tail {
            self.push(self.data[i]);
        }
        self.head = tail;
        (head, tail)
    }

    /// Port of Tas_QueRestore (giaCTas.c).
    fn restore(&mut self, (head, tail): (usize, usize)) {
        self.head = head;
        self.tail = tail;
    }
}

impl Queue<Option<Var>> {
    /// Port of Tas_QueFinish (giaCTas.c): terminates the clause being built and returns its
    /// handle.
    fn finish(&mut self) -> AnalysisHandle {
        let head = self.head;
        assert!(self.head < self.tail, "finishing an empty analysis clause");
        self.push(None);
        self.head = self.tail;
        AnalysisHandle(head)
    }

    fn entry(&self, i: usize) -> Var {
        self.data[i].expect("analysis queue entry is a clause terminator")
    }

    /// Vars of the terminated clause starting at `handle`, head var first.
    fn clause(&self, handle: AnalysisHandle) -> impl Iterator<Item = Var> + '_ {
        self.data[handle.0..].iter().map_while(|entry| *entry)
    }
}

/// Port of Tas_Man_t (giaCTas.c), restricted to the state the `Tas_ManSolveMiterNc` path uses.
pub struct TasSolver<'a> {
    aig: &'a Aig,
    params: TasParams,
    /// `Gia_ObjRefNum`, used to pick the decision fanin.
    fanouts: Vec<u32>,
    /// `fMark0`/`fMark1`/`Value` of each var.
    assignment: Vec<Option<Assigned>>,
    /// `pProp` together with `vLevReas`.
    trail: Vec<TrailEntry>,
    prop_head: usize,
    /// `pJust`.
    justify: Queue<Var>,
    /// `pClauses`: clauses under analysis, each terminated by `None`.
    analysis: Queue<Option<Var>>,
    /// `fPhase`, with the vars to clear in `seen_vars` (`vTemp`).
    seen: Vec<bool>,
    seen_vars: Vec<Var>,
    /// `pStore`.
    clauses: Vec<LearnedClause>,
    /// `pWatches`, indexed by the raw literal that falsifies the watched clause literal.
    watches: Vec<Option<ClauseId>>,
    /// `vWatchLits`.
    watched_lits: Vec<Lit>,
    /// `nBTThis`: decisions whose both branches failed and were resolved.
    resolutions: u32,
    /// `nJustThis`: largest justification frontier seen.
    max_frontier: usize,
}

impl<'a> TasSolver<'a> {
    /// Port of Tas_ManAlloc (giaCTas.c) plus the `Gia_ManCreateRefs` call of
    /// Tas_ManSolveMiterNcOutVals.
    pub fn new(aig: &'a Aig, params: TasParams) -> TasSolver<'a> {
        let num_vars = aig.num_vars();
        TasSolver {
            aig,
            params,
            fanouts: aig.fanout_counts(),
            assignment: vec![None; num_vars],
            trail: Vec::new(),
            prop_head: 0,
            justify: Queue::new(Vec::new()),
            analysis: Queue::new(vec![None]),
            seen: vec![false; num_vars],
            seen_vars: Vec::new(),
            clauses: Vec::new(),
            watches: vec![None; 2 * num_vars],
            watched_lits: Vec::new(),
            resolutions: 0,
            max_frontier: 0,
        }
    }

    /// Port of Tas_ManSolve (giaCTas.c) with `pObj2 = NULL`: decides whether `root` can be 1 and
    /// reads the model out as Tas_ManSaveModel does.
    pub fn solve(&mut self, root: Lit) -> CoOutcome {
        if root == Lit::FALSE {
            return CoOutcome::Proved;
        }
        if root == Lit::TRUE {
            return CoOutcome::Disproved(Vec::new());
        }
        assert!(
            self.trail.is_empty() && self.prop_head == 0,
            "Tas solve started with a non-empty trail"
        );
        assert!(
            self.justify.head == 0 && self.justify.tail == 0,
            "Tas solve started with a non-empty justification queue"
        );
        assert!(
            self.analysis.head == 1 && self.analysis.tail == 1,
            "Tas solve started with a non-empty analysis queue"
        );
        self.resolutions = 0;
        self.max_frontier = 0;
        self.assign(root, DecisionLevel::ROOT, Reason::Decision);
        let refuted = self.solve_rec(DecisionLevel::ROOT).is_some();
        let model = (!refuted && !self.limits_exceeded()).then(|| self.save_model());
        self.cancel_until(0);
        self.justify.head = 0;
        self.justify.tail = 0;
        self.analysis.head = 1;
        self.analysis.tail = 1;
        for &lit in &self.watched_lits {
            self.watches[lit.raw() as usize] = None;
        }
        self.watched_lits.clear();
        self.clauses.clear();
        if self.limits_exceeded() {
            return CoOutcome::Undecided;
        }
        match model {
            Some(model) => CoOutcome::Disproved(model),
            None => CoOutcome::Proved,
        }
    }

    /// Port of Tas_ManCheckLimits (giaCTas.c).
    fn limits_exceeded(&self) -> bool {
        self.max_frontier > self.params.justification_limit as usize
            || self.resolutions > self.params.conflict_limit
    }

    /// Port of Tas_ManSaveModel (giaCTas.c): CI values in trail order.
    fn save_model(&self) -> Vec<CiValue> {
        self.trail
            .iter()
            .filter_map(|entry| match self.aig.node(entry.var) {
                Node::Ci { position } => Some(CiValue {
                    ci: position,
                    value: self.value(entry.var).expect("trail var is assigned"),
                }),
                Node::And { .. } => None,
                Node::Const => panic!("constant node on the Tas trail"),
            })
            .collect()
    }

    fn value(&self, var: Var) -> Option<bool> {
        self.assignment[var.index()].map(|assigned| assigned.value)
    }

    fn is_assigned(&self, var: Var) -> bool {
        self.assignment[var.index()].is_some()
    }

    /// Value of `lit`, `None` if its var is unassigned (`Tas_VarFanin0Value` returning 2).
    fn lit_value(&self, lit: Lit) -> Option<bool> {
        self.value(lit.var())
            .map(|value| value != lit.is_complemented())
    }

    /// Port of Tas_VarToLit (giaCTas.c): the literal of `var` that is true.
    fn true_lit(&self, var: Var) -> Lit {
        let value = self.value(var).expect("Tas_VarToLit on an unassigned var");
        Lit::new(var, !value)
    }

    fn trail_entry(&self, var: Var) -> &TrailEntry {
        let assigned = self.assignment[var.index()]
            .unwrap_or_else(|| panic!("var {var:?} is unassigned but used as a reason"));
        &self.trail[assigned.trail_index]
    }

    /// Port of Tas_VarDecLevel (giaCTas.c).
    fn level(&self, var: Var) -> DecisionLevel {
        self.trail_entry(var).level
    }

    fn and_fanins(&self, var: Var) -> (Lit, Lit) {
        match self.aig.node(var) {
            Node::And { fanin0, fanin1 } => (fanin0, fanin1),
            other => panic!("var {var:?} is {other:?}, expected an AND"),
        }
    }

    /// Port of Tas_VarIsJust (giaCTas.c).
    fn is_justification(&self, var: Var) -> bool {
        match self.aig.node(var) {
            Node::And { fanin0, fanin1 } => {
                !self.is_assigned(fanin0.var()) && !self.is_assigned(fanin1.var())
            }
            Node::Ci { .. } | Node::Const => false,
        }
    }

    /// Port of Tas_ManCancelUntil (giaCTas.c).
    fn cancel_until(&mut self, bound: usize) {
        assert!(bound <= self.trail.len(), "cancel bound past the trail end");
        for entry in &self.trail[bound..] {
            self.assignment[entry.var.index()] = None;
        }
        self.trail.truncate(bound);
        self.prop_head = bound;
    }

    /// Port of Tas_ManAssign (giaCTas.c): makes `lit` true.
    fn assign(&mut self, lit: Lit, level: DecisionLevel, reason: Reason) {
        let var = lit.var();
        assert!(
            self.aig.is_ci(var) || self.aig.is_and(var),
            "Tas can only assign CIs and ANDs, got {var:?}"
        );
        assert!(!self.is_assigned(var), "var {var:?} assigned twice");
        self.assignment[var.index()] = Some(Assigned {
            value: !lit.is_complemented(),
            trail_index: self.trail.len(),
        });
        self.trail.push(TrailEntry { var, level, reason });
    }

    /// Port of Tas_ManDeriveReason (giaCTas.c): resolves away the vars of `level` in the clause
    /// under construction until only its unreasoned var (the decision) is left, at the head.
    fn derive_reason(&mut self, level: DecisionLevel) {
        let head = self.analysis.head;
        assert!(
            self.analysis.data[head].is_none(),
            "analysis clause head is filled"
        );
        assert!(head + 1 < self.analysis.tail, "analysis clause is empty");
        self.seen_vars.clear();
        let mut kept = head + 1;
        let mut i = head + 1;
        while i < self.analysis.tail {
            let var = self.analysis.entry(i);
            i += 1;
            if self.seen[var.index()] {
                continue;
            }
            self.seen[var.index()] = true;
            self.seen_vars.push(var);
            let entry = *self.trail_entry(var);
            if entry.level < level {
                self.analysis.data[kept] = Some(var);
                kept += 1;
                continue;
            }
            assert_eq!(entry.level, level, "analysis var above the conflict level");
            match entry.reason {
                Reason::Clause(id) => {
                    let lits_len = self.clauses[id.0].lits.len();
                    assert_eq!(
                        self.clauses[id.0].lits[0].var(),
                        var,
                        "reason clause does not start with its implied var"
                    );
                    for j in 1..lits_len {
                        let lit = self.clauses[id.0].lits[j];
                        assert_eq!(
                            self.lit_value(lit),
                            Some(false),
                            "reason clause literal is not false"
                        );
                        self.analysis.push(Some(lit.var()));
                    }
                }
                Reason::Decision => {
                    if self.analysis.data[head].is_none() {
                        self.analysis.data[head] = Some(var);
                    } else {
                        assert_eq!(
                            level,
                            DecisionLevel::ROOT,
                            "two decisions at one level in conflict analysis"
                        );
                        self.analysis.push(Some(var));
                    }
                }
                Reason::Gate { first, second } => {
                    self.analysis.push(Some(first));
                    if let Some(second) = second {
                        self.analysis.push(Some(second));
                    }
                }
            }
        }
        assert!(
            self.analysis.data[head].is_some(),
            "Tas_ManDeriveReason(): Failed to derive the clause"
        );
        self.analysis.tail = kept;
        for &var in &self.seen_vars {
            self.seen[var.index()] = false;
        }
    }

    /// Port of Tas_ManAnalyze (giaCTas.c): clause of a gate conflict.
    fn analyze(
        &mut self,
        level: DecisionLevel,
        var: Var,
        fanin0: Var,
        fanin1: Option<Var>,
    ) -> AnalysisHandle {
        assert!(self.analysis.is_empty(), "analysis queue busy");
        self.analysis.push(None);
        self.analysis.push(Some(var));
        self.analysis.push(Some(fanin0));
        if let Some(fanin1) = fanin1 {
            self.analysis.push(Some(fanin1));
        }
        self.derive_reason(level);
        self.analysis.finish()
    }

    /// Port of Tas_ManResolve (giaCTas.c): resolves two clauses on their common head var.
    fn resolve(&mut self, first: AnalysisHandle, second: AnalysisHandle) -> AnalysisHandle {
        assert!(
            self.analysis.data[first.0].is_some(),
            "resolving an empty clause"
        );
        assert_eq!(
            self.analysis.data[first.0], self.analysis.data[second.0],
            "resolved clauses have different heads"
        );
        assert!(self.analysis.is_empty(), "analysis queue busy");
        self.analysis.push(None);
        let mut level_max: Option<DecisionLevel> = None;
        for handle in [first, second] {
            let mut i = handle.0 + 1;
            while let Some(var) = self.analysis.data[i] {
                i += 1;
                if self.seen[var.index()] {
                    continue;
                }
                self.seen[var.index()] = true;
                self.analysis.push(Some(var));
                let level = self.level(var);
                level_max = Some(level_max.map_or(level, |max| max.max(level)));
            }
        }
        for i in self.analysis.head + 1..self.analysis.tail {
            let var = self.analysis.entry(i);
            self.seen[var.index()] = false;
        }
        self.derive_reason(level_max.expect("resolvent has no literals"));
        self.analysis.finish()
    }

    /// Port of Tas_ManWatchClause (giaCTas.c): prepends `id` to the watch list of `lit`.
    fn watch_clause(&mut self, id: ClauseId, lit: Lit) {
        let falsifier = !lit;
        let clause = &mut self.clauses[id.0];
        assert!(clause.lits.len() >= 2, "watching a unit clause");
        let slot = if clause.lits[0] == lit {
            0
        } else {
            assert_eq!(clause.lits[1], lit, "watched literal not in a watch slot");
            1
        };
        let list = &mut self.watches[falsifier.raw() as usize];
        clause.next[slot] = *list;
        if list.is_none() {
            self.watched_lits.push(falsifier);
        }
        *list = Some(id);
    }

    /// Port of Tas_ManCreateCls (giaCTas.c): stores the analysed clause as a learned clause
    /// unless it is unit.
    fn create_clause(&mut self, handle: AnalysisHandle) {
        assert!(self.analysis.is_empty(), "analysis queue busy");
        assert!(
            self.analysis.data[handle.0].is_some(),
            "learning an empty clause"
        );
        let lits: Vec<Lit> = self
            .analysis
            .clause(handle)
            .map(|var| !self.true_lit(var))
            .collect();
        if lits.len() == 1 {
            return;
        }
        let (watch0, watch1) = (lits[0], lits[1]);
        let id = ClauseId(self.clauses.len());
        self.clauses.push(LearnedClause {
            lits,
            next: [None, None],
        });
        self.watch_clause(id, watch0);
        self.watch_clause(id, watch1);
    }

    /// Port of Tas_ManCreateFromCls (giaCTas.c): analysis clause of a falsified learned clause.
    fn create_from_clause(&mut self, id: ClauseId, level: DecisionLevel) -> AnalysisHandle {
        assert!(self.analysis.is_empty(), "analysis queue busy");
        self.analysis.push(None);
        for j in 0..self.clauses[id.0].lits.len() {
            let lit = self.clauses[id.0].lits[j];
            assert_eq!(
                self.lit_value(lit),
                Some(false),
                "conflict clause literal is not false"
            );
            self.analysis.push(Some(lit.var()));
        }
        self.derive_reason(level);
        self.analysis.finish()
    }

    fn link(&self, link: WatchLink) -> Option<ClauseId> {
        match link {
            WatchLink::Head(lit) => self.watches[lit.raw() as usize],
            WatchLink::Next(id) => self.clauses[id.0].next[1],
        }
    }

    fn set_link(&mut self, link: WatchLink, target: Option<ClauseId>) {
        match link {
            WatchLink::Head(lit) => self.watches[lit.raw() as usize] = target,
            WatchLink::Next(id) => self.clauses[id.0].next[1] = target,
        }
    }

    /// Port of Tas_ManPropagateWatch (giaCTas.c): visits the clauses watching `!lit` after
    /// `lit` became true.
    fn propagate_watch(&mut self, level: DecisionLevel, lit: Lit) -> Option<AnalysisHandle> {
        let falsified = !lit;
        let mut prev = WatchLink::Head(lit);
        while let Some(id) = self.link(prev) {
            let clause = &mut self.clauses[id.0];
            if clause.lits[0] == falsified {
                clause.lits.swap(0, 1);
                clause.next.swap(0, 1);
            }
            assert_eq!(
                clause.lits[1], falsified,
                "watch list holds a clause not watching the literal"
            );
            let first = clause.lits[0];
            if self.lit_value(first) == Some(true) {
                prev = WatchLink::Next(id);
                continue;
            }
            let replacement = (2..self.clauses[id.0].lits.len())
                .find(|&i| self.lit_value(self.clauses[id.0].lits[i]) != Some(false));
            if let Some(i) = replacement {
                let clause = &mut self.clauses[id.0];
                clause.lits[1] = clause.lits[i];
                clause.lits[i] = falsified;
                let (new_watch, next) = (clause.lits[1], clause.next[1]);
                self.set_link(prev, next);
                self.watch_clause(id, new_watch);
                continue;
            }
            if !self.is_assigned(first.var()) {
                self.assign(first, level, Reason::Clause(id));
                prev = WatchLink::Next(id);
                continue;
            }
            assert_eq!(
                self.lit_value(first),
                Some(false),
                "conflicting clause has a true literal"
            );
            return Some(self.create_from_clause(id, level));
        }
        None
    }

    /// Port of Tas_ManPropagateOne (giaCTas.c).
    fn propagate_one(&mut self, var: Var, level: DecisionLevel) -> Option<AnalysisHandle> {
        if let Some(conflict) = self.propagate_watch(level, self.true_lit(var)) {
            return Some(conflict);
        }
        let (fanin0, fanin1) = match self.aig.node(var) {
            Node::Ci { .. } => return None,
            Node::And { fanin0, fanin1 } => (fanin0, fanin1),
            Node::Const => panic!("constant node on the Tas trail"),
        };
        let value0 = self.lit_value(fanin0);
        let value1 = self.lit_value(fanin1);
        if self.value(var) == Some(true) {
            match (value0, value1) {
                (Some(false), Some(false)) => {
                    return Some(self.analyze(level, var, fanin0.var(), Some(fanin1.var())));
                }
                (Some(false), _) => return Some(self.analyze(level, var, fanin0.var(), None)),
                (_, Some(false)) => return Some(self.analyze(level, var, fanin1.var(), None)),
                _ => {}
            }
            let reason = Reason::Gate {
                first: var,
                second: None,
            };
            if value0.is_none() {
                self.assign(fanin0, level, reason);
            }
            if value1.is_none() {
                self.assign(fanin1, level, reason);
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
            self.imply_zero_fanin(var, level, (fanin0, value0), (fanin1, value1));
            return None;
        }
        debug_assert!(
            !self.justify.data[self.justify.head..self.justify.tail].contains(&var),
            "var {var:?} queued for justification twice"
        );
        self.justify.push(var);
        None
    }

    /// The shared tail of Tas_ManPropagateOne and Tas_ManPropagateTwo (giaCTas.c): an AND at 0
    /// with one fanin at 1 forces the unassigned fanin to 0.
    fn imply_zero_fanin(
        &mut self,
        var: Var,
        level: DecisionLevel,
        (fanin0, value0): (Lit, Option<bool>),
        (fanin1, value1): (Lit, Option<bool>),
    ) {
        if value0.is_none() {
            let reason = Reason::Gate {
                first: var,
                second: Some(fanin1.var()),
            };
            self.assign(!fanin0, level, reason);
        }
        if value1.is_none() {
            let reason = Reason::Gate {
                first: var,
                second: Some(fanin0.var()),
            };
            self.assign(!fanin1, level, reason);
        }
    }

    /// Port of Tas_ManPropagateTwo (giaCTas.c): revisits a queued AND at 0 once a fanin is
    /// assigned.
    fn propagate_two(&mut self, var: Var, level: DecisionLevel) -> Option<AnalysisHandle> {
        assert_eq!(self.value(var), Some(false), "justified AND is not at 0");
        let (fanin0, fanin1) = self.and_fanins(var);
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
            "justified AND has no assigned fanin"
        );
        self.imply_zero_fanin(var, level, (fanin0, value0), (fanin1, value1));
        None
    }

    /// Port of Tas_ManPropagate (giaCTas.c).
    fn propagate(&mut self, level: DecisionLevel) -> Option<AnalysisHandle> {
        loop {
            let mut i = self.prop_head;
            while i < self.trail.len() {
                let var = self.trail[i].var;
                if let Some(conflict) = self.propagate_one(var, level) {
                    return Some(conflict);
                }
                i += 1;
            }
            self.prop_head = self.trail.len();
            let mut kept = self.justify.head;
            for i in self.justify.head..self.justify.tail {
                let var = self.justify.data[i];
                if self.is_justification(var) {
                    self.justify.data[kept] = var;
                    kept += 1;
                } else if let Some(conflict) = self.propagate_two(var, level) {
                    return Some(conflict);
                }
            }
            if kept == self.justify.tail {
                return None;
            }
            self.justify.tail = kept;
        }
    }

    /// Port of Tas_ManDecideHighest (giaCTas.c): the queued AND with the highest var id.
    fn decide_highest(&self) -> Var {
        self.justify.data[self.justify.head..self.justify.tail]
            .iter()
            .copied()
            .reduce(|best, var| if best < var { var } else { best })
            .expect("deciding with an empty justification queue")
    }

    /// Port of Tas_ManSolve_rec (giaCTas.c): `Some` is the learned clause refuting the current
    /// assignment, `None` means satisfied or out of limits.
    fn solve_rec(&mut self, level: DecisionLevel) -> Option<AnalysisHandle> {
        assert!(
            self.prop_head < self.trail.len(),
            "solving with nothing to propagate"
        );
        if let Some(conflict) = self.propagate(level) {
            self.create_clause(conflict);
            return Some(conflict);
        }
        assert_eq!(self.prop_head, self.trail.len(), "propagation left work");
        if self.justify.is_empty() {
            return None;
        }
        self.max_frontier = self.max_frontier.max(self.justify.tail - self.justify.head);
        if self.limits_exceeded() {
            return None;
        }
        let prop_head = self.prop_head;
        let justify_window = self.justify.store();
        let gate = self.decide_highest();
        assert!(
            self.is_justification(gate),
            "decision gate has an assigned fanin"
        );
        let (fanin0, fanin1) = self.and_fanins(gate);
        let decision = if self.fanouts[fanin0.var().index()] > self.fanouts[fanin1.var().index()] {
            !fanin0
        } else {
            !fanin1
        };
        let decision_var = Some(decision.var());

        self.assign(decision, level.next(), Reason::Decision);
        let learned0 = self.solve_rec(level.next())?;
        if self.analysis.data[learned0.0] != decision_var {
            return Some(learned0);
        }
        self.cancel_until(prop_head);
        self.justify.restore(justify_window);

        self.assign(!decision, level.next(), Reason::Decision);
        let learned1 = self.solve_rec(level.next())?;
        if self.analysis.data[learned1.0] != decision_var {
            return Some(learned1);
        }
        let resolvent = self.resolve(learned0, learned1);
        self.create_clause(resolvent);
        self.resolutions += 1;
        Some(resolvent)
    }
}

/// Port of Tas_ManSolveMiterNc (giaCTas.c) via Tas_ManSolveMiterNcOutVals without OutVals: one
/// outcome per miter CO, in CO order.
pub fn solve_miter_nc(miter: &Aig, conflict_limit: u32) -> Vec<CoOutcome> {
    let mut solver = TasSolver::new(
        miter,
        TasParams {
            conflict_limit,
            ..TasParams::default()
        },
    );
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
