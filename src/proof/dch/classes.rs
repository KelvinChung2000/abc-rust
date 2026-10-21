//! Candidate equivalence classes (`Dch_Cla_t`, dchClass.c).
//!
//! A class is a list of vars in increasing order whose first element is the representative.
//! Constant candidates carry [`Var::CONST`] as their representative and form no class list.

use std::hash::Hash;

use rustc_hash::FxHashMap;

use crate::aig::Var;

#[derive(Clone, Debug)]
pub(crate) struct CandidateClasses {
    /// Candidate representative per var (`Aig_ObjRepr`); `Var::CONST` marks a constant candidate.
    repr: Vec<Option<Var>>,
    /// Class members by representative var (`pId2Class`), representative first.
    classes: Vec<Option<Vec<Var>>>,
    num_const_candidates: usize,
}

impl CandidateClasses {
    /// Port of Dch_ClassesPrepare (dchClass.c) with `fLatchCorr = 0`, `nMaxLevs = 0`, including
    /// its closing Dch_ClassesRefine.
    ///
    /// ABC buckets `candidates` by a simulation hash and then splits each bucket by exact
    /// equality; because Dch_ClassesRefine revisits every class split off during the same pass,
    /// the result is exactly the grouping by `signature`, which is computed here directly.
    pub fn prepare<K: Hash + Eq>(
        num_vars: usize,
        candidates: impl Iterator<Item = Var>,
        is_const: impl Fn(Var) -> bool,
        signature: impl Fn(Var) -> K,
    ) -> CandidateClasses {
        let mut classes = CandidateClasses {
            repr: vec![None; num_vars],
            classes: vec![None; num_vars],
            num_const_candidates: 0,
        };
        let mut groups: FxHashMap<K, Var> = FxHashMap::default();
        let mut members: Vec<Vec<Var>> = vec![Vec::new(); num_vars];
        for var in candidates {
            if is_const(var) {
                classes.repr[var.index()] = Some(Var::CONST);
                classes.num_const_candidates += 1;
                continue;
            }
            let repr = *groups.entry(signature(var)).or_insert(var);
            members[repr.index()].push(var);
        }
        for (index, class) in members.into_iter().enumerate() {
            if class.len() < 2 {
                continue;
            }
            let repr = Var::from_index(index);
            for &member in &class[1..] {
                classes.repr[member.index()] = Some(repr);
            }
            classes.classes[index] = Some(class);
        }
        classes
    }

    pub fn repr(&self, var: Var) -> Option<Var> {
        self.repr[var.index()]
    }

    pub fn is_const_candidate(&self, var: Var) -> bool {
        self.repr[var.index()] == Some(Var::CONST)
    }

    /// Port of Dch_ClassesReadClass (dchClass.c).
    pub fn class(&self, repr: Var) -> &[Var] {
        let class = self.classes[repr.index()]
            .as_deref()
            .unwrap_or_else(|| panic!("{repr:?} is not the representative of a class"));
        debug_assert!(class.len() > 1);
        class
    }

    /// Port of Dch_ClassesRefineOneClass (dchClass.c). `equal(repr, member)` must be reflexive.
    pub fn refine_one(
        &mut self,
        repr: Var,
        recursive: bool,
        equal: &impl Fn(Var, Var) -> bool,
    ) -> usize {
        let (old, new): (Vec<Var>, Vec<Var>) = self
            .class(repr)
            .iter()
            .partition(|&&member| equal(repr, member));
        if new.is_empty() {
            return 0;
        }
        assert_eq!(
            old.first(),
            Some(&repr),
            "class split lost its representative"
        );
        self.classes[repr.index()] = None;
        let new_repr = new[0];
        for (i, &member) in old.iter().enumerate() {
            self.repr[member.index()] = (i > 0).then_some(repr);
        }
        for (i, &member) in new.iter().enumerate() {
            self.repr[member.index()] = (i > 0).then_some(new_repr);
        }
        let new_is_class = new.len() > 1;
        if old.len() > 1 {
            self.classes[repr.index()] = Some(old);
        }
        if new_is_class {
            self.classes[new_repr.index()] = Some(new);
        }
        if recursive && new_is_class {
            return 1 + self.refine_one(new_repr, true, equal);
        }
        1
    }

    /// Port of Dch_ClassesRefine (dchClass.c). Classes split off during the pass have larger
    /// representatives and are visited later in the same pass.
    pub fn refine_all(&mut self, equal: &impl Fn(Var, Var) -> bool) -> usize {
        let mut refinements = 0;
        for index in 0..self.classes.len() {
            if self.classes[index].is_some() {
                refinements += self.refine_one(Var::from_index(index), false, equal);
            }
        }
        refinements
    }

    /// Port of Dch_ClassesCollectConst1Group (dchClass.c): constant candidates among the
    /// `window` vars starting at `start`.
    pub fn collect_const_group(&self, start: Var, window: usize) -> Vec<Var> {
        let end = (start.index() + window).min(self.repr.len());
        (start.index()..end)
            .map(Var::from_index)
            .filter(|&var| self.is_const_candidate(var))
            .collect()
    }

    /// Port of Dch_ClassesRefineConst1Group (dchClass.c). `roots` are constant candidates in
    /// increasing order.
    pub fn refine_const_group(
        &mut self,
        roots: &[Var],
        recursive: bool,
        is_const: &impl Fn(Var) -> bool,
        equal: &impl Fn(Var, Var) -> bool,
    ) -> usize {
        let new: Vec<Var> = roots
            .iter()
            .copied()
            .filter(|&var| !is_const(var))
            .collect();
        let Some(&new_repr) = new.first() else {
            return 0;
        };
        self.num_const_candidates -= new.len();
        self.repr[new_repr.index()] = None;
        if new.len() == 1 {
            return 1;
        }
        for &member in &new[1..] {
            self.repr[member.index()] = Some(new_repr);
        }
        assert!(
            self.classes[new_repr.index()].is_none(),
            "constant candidate {new_repr:?} already heads a class"
        );
        self.classes[new_repr.index()] = Some(new);
        if recursive {
            return 1 + self.refine_one(new_repr, true, equal);
        }
        1
    }
}
