//! Refinement of candidate classes by a SAT counter-example (dchSimSat.c).

use crate::aig::{Aig, Node, Var};
use crate::sat::SatSolver;

use super::sweep::Sweeper;
use super::traverse::{Dfs, TravIds, run_dfs};

/// Window of Dch_ManResimulateCex2 for constant candidates.
const CONST_GROUP_WINDOW: usize = 500;

/// Dch_ManResimulateSolved_rec / Dch_ManResimulateOther_rec (dchSimSat.c): simulates one
/// pattern through the unvisited TFI, taking CI values from `ci_value`.
struct Resimulate<'s, C> {
    aig: &'s Aig,
    trav: &'s mut TravIds,
    cex: &'s mut [bool],
    ci_value: C,
}

impl<C: FnMut(Var) -> bool> Dfs for Resimulate<'_, C> {
    fn enter(&mut self, var: Var) -> bool {
        if self.trav.is_current(var) {
            return false;
        }
        self.trav.set_current(var);
        if self.aig.is_ci(var) {
            self.cex[var.index()] = (self.ci_value)(var);
            return false;
        }
        true
    }

    fn children(&self, var: Var) -> [Option<Var>; 3] {
        match self.aig.node(var) {
            Node::And { fanin0, fanin1 } => [Some(fanin0.var()), Some(fanin1.var()), None],
            Node::Const | Node::Ci { .. } => unreachable!("only ANDs are expanded"),
        }
    }

    fn exit(&mut self, var: Var) {
        let Node::And { fanin0, fanin1 } = self.aig.node(var) else {
            unreachable!("only ANDs are expanded")
        };
        let value = |lit: crate::aig::Lit| self.cex[lit.var().index()] ^ lit.is_complemented();
        self.cex[var.index()] = value(fanin0) & value(fanin1);
    }
}

impl<S: SatSolver, F: FnMut() -> S> Sweeper<'_, S, F> {
    /// Port of Dch_ManCollectTfoCands (dchSimSat.c): constant candidates and class
    /// representatives whose members lie in the TFO of `a` or `b`, each sorted by var.
    fn collect_tfo_candidates(&mut self, a: Var, b: Var) -> (Vec<Var>, Vec<Var>) {
        let mut roots = Vec::new();
        let mut class_reprs = Vec::new();
        self.trav.increment();
        self.trav.set_current(Var::CONST);
        let mut stack = vec![b, a];
        while let Some(var) = stack.pop() {
            if self.trav.is_current(var) {
                continue;
            }
            self.trav.set_current(var);
            stack.extend(self.fanouts[var.index()].iter().rev().copied());
            match self.classes.repr(var) {
                None => {}
                Some(Var::CONST) => roots.push(var),
                Some(repr) => {
                    if !self.class_marked[repr.index()] {
                        self.class_marked[repr.index()] = true;
                        class_reprs.push(repr);
                    }
                }
            }
        }
        roots.sort_unstable();
        class_reprs.sort_unstable();
        for repr in &class_reprs {
            self.class_marked[repr.index()] = false;
        }
        (roots, class_reprs)
    }

    /// Simulates the counter-example in the cones of `obj` and `repr`, then a random pattern in
    /// the cones of `others`, sharing one traversal id as ABC does.
    fn resimulate_cones(&mut self, obj: Var, repr: Var, others: &[Var]) {
        self.trav.increment();
        self.trav.set_current(Var::CONST);
        let (sat, fraig_of) = (&self.sat, &self.fraig_of);
        let mut solved = Resimulate {
            aig: self.aig,
            trav: &mut self.trav,
            cex: &mut self.cex,
            ci_value: |ci: Var| {
                let fraig = fraig_of[ci.index()].expect("CIs always have a fraig");
                debug_assert!(!fraig.is_complemented());
                sat.model_value(fraig.var())
            },
        };
        run_dfs(&mut solved, obj);
        run_dfs(&mut solved, repr);
        let random = &mut self.random;
        let mut other = Resimulate {
            aig: self.aig,
            trav: &mut self.trav,
            cex: &mut self.cex,
            ci_value: |_: Var| random.next_u32() & 1 == 1,
        };
        for &root in others {
            run_dfs(&mut other, root);
        }
    }

    /// Port of Dch_ManResimulateCex (dchSimSat.c), the default `fSimulateTfo` path.
    pub(super) fn resimulate_cex(&mut self, obj: Var, repr: Var) {
        let (roots, class_reprs) = self.collect_tfo_candidates(obj, repr);
        self.resimulate_cones(obj, repr, &roots);
        let phases = self.phases;
        let cex = &self.cex;
        let is_const = |var: Var| phases[var.index()] == cex[var.index()];
        let equal = |a: Var, b: Var| {
            (phases[a.index()] == phases[b.index()]) == (cex[a.index()] == cex[b.index()])
        };
        let const_refinements = self
            .classes
            .refine_const_group(&roots, false, &is_const, &equal);
        let mut class_refinements = 0;
        for class_repr in class_reprs {
            let members = self.classes.class(class_repr).to_vec();
            let random = &mut self.random;
            let mut other = Resimulate {
                aig: self.aig,
                trav: &mut self.trav,
                cex: &mut self.cex,
                ci_value: |_: Var| random.next_u32() & 1 == 1,
            };
            for member in members {
                run_dfs(&mut other, member);
            }
            let cex = &self.cex;
            let equal = |a: Var, b: Var| {
                (phases[a.index()] == phases[b.index()]) == (cex[a.index()] == cex[b.index()])
            };
            class_refinements += self.classes.refine_one(class_repr, false, &equal);
        }
        if repr == Var::CONST {
            assert!(const_refinements > 0, "counter-example refined no constant");
        } else {
            assert!(class_refinements > 0, "counter-example refined no class");
        }
    }

    /// Port of Dch_ManResimulateCex2 (dchSimSat.c), the `-t` path that refines only the class
    /// of `obj`. The constant window counts vars; ABC counts `Aig_Man_t` ids, which also number
    /// COs, so the windows agree only when no CO id precedes the window's last var.
    pub(super) fn resimulate_cex_class(&mut self, obj: Var, repr: Var) {
        let is_const_candidate = self.classes.is_const_candidate(obj);
        let roots = if is_const_candidate {
            self.classes.collect_const_group(obj, CONST_GROUP_WINDOW)
        } else {
            self.classes.class(repr).to_vec()
        };
        self.resimulate_cones(obj, repr, &roots);
        let phases = self.phases;
        let cex = &self.cex;
        let is_const = |var: Var| phases[var.index()] == cex[var.index()];
        let equal = |a: Var, b: Var| {
            (phases[a.index()] == phases[b.index()]) == (cex[a.index()] == cex[b.index()])
        };
        let refinements = if is_const_candidate {
            self.classes
                .refine_const_group(&roots, false, &is_const, &equal)
        } else {
            self.classes.refine_one(repr, false, &equal)
        };
        assert!(refinements > 0, "counter-example refined nothing");
    }
}
