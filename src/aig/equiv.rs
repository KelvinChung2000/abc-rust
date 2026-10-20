//! Candidate equivalence classes over the vars of one AIG, as ABC keeps them in `pReprs` and
//! `pNexts`: each member points at its class head, and the members are chained in increasing var
//! order starting at the head. Constant candidates point at [`Repr::Const`] and are not chained.

use crate::aig::Var;

/// Representative of a var (ABC's `iRepr`: `GIA_VOID`, `0` or a node id).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Repr {
    /// No representative: the var is a class head or in no class.
    None,
    /// Candidate for constant 0 (up to its phase).
    Const,
    /// Member of the class whose head is this var. The head is smaller than the member.
    Node(Var),
}

#[derive(Clone, Debug)]
pub struct EquivClasses {
    repr: Vec<Repr>,
    next: Vec<Option<Var>>,
}

impl EquivClasses {
    /// Classes over `num_vars` vars, each in no class.
    pub fn new(num_vars: usize) -> EquivClasses {
        EquivClasses {
            repr: vec![Repr::None; num_vars],
            next: vec![None; num_vars],
        }
    }

    pub fn num_vars(&self) -> usize {
        self.repr.len()
    }

    pub fn repr(&self, var: Var) -> Repr {
        self.repr[var.index()]
    }

    pub fn set_repr(&mut self, var: Var, repr: Repr) {
        if let Repr::Node(head) = repr {
            assert!(
                head < var,
                "class head {head:?} must precede member {var:?}"
            );
        }
        self.repr[var.index()] = repr;
    }

    pub fn next(&self, var: Var) -> Option<Var> {
        self.next[var.index()]
    }

    pub fn set_next(&mut self, var: Var, next: Option<Var>) {
        self.next[var.index()] = next;
    }

    /// `Gia_ObjReprObj`: the representative var, `Var::CONST` for a constant candidate.
    pub fn representative(&self, var: Var) -> Option<Var> {
        match self.repr(var) {
            Repr::None => None,
            Repr::Const => Some(Var::CONST),
            Repr::Node(head) => Some(head),
        }
    }

    /// `Gia_ObjReprSelf`: the representative, or `var` itself when it has none.
    pub fn repr_self(&self, var: Var) -> Var {
        self.representative(var).unwrap_or(var)
    }

    /// `Gia_ObjIsConst`.
    pub fn is_const(&self, var: Var) -> bool {
        self.repr(var) == Repr::Const
    }

    /// `Gia_ObjIsHead`.
    pub fn is_head(&self, var: Var) -> bool {
        self.repr(var) == Repr::None && self.next(var).is_some()
    }

    /// `Gia_ObjIsTail`.
    pub fn is_tail(&self, var: Var) -> bool {
        matches!(self.repr(var), Repr::Node(_)) && self.next(var).is_none()
    }

    /// `Gia_ObjIsClass`: head or member of a non-constant class.
    pub fn is_class(&self, var: Var) -> bool {
        matches!(self.repr(var), Repr::Node(_)) || self.next(var).is_some()
    }

    /// Members of the class headed by `head`, the head first (`Gia_ClassForEachObj`).
    ///
    /// # Panics
    /// If `head` is not a class head.
    pub fn class_members(&self, head: Var) -> Vec<Var> {
        assert!(self.is_head(head), "{head:?} is not a class head");
        let mut members = vec![head];
        let mut cur = self.next(head);
        while let Some(var) = cur {
            members.push(var);
            cur = self.next(var);
        }
        members
    }

    /// Class heads in increasing var order (`Gia_ManForEachClass`).
    pub fn heads(&self) -> impl Iterator<Item = Var> + '_ {
        (1..self.num_vars())
            .map(Var::from_index)
            .filter(|&v| self.is_head(v))
    }

    /// Port of Cec_ManSimClassRemoveOne (cecClass.c): takes `var` out of its class or out of
    /// the constant candidates.
    pub fn remove_one(&mut self, var: Var) {
        if self.is_const(var) {
            self.set_repr(var, Repr::None);
            return;
        }
        if !self.is_class(var) {
            return;
        }
        let head = match self.repr(var) {
            Repr::Node(head) => head,
            Repr::None => var,
            Repr::Const => unreachable!("constant candidates were handled above"),
        };
        let rest: Vec<Var> = self
            .class_members(head)
            .into_iter()
            .filter(|&m| m != var)
            .collect();
        self.create_class(&rest);
        self.create_class(&[var]);
    }

    /// Port of Cec_ManSimClassCreate (cecClass.c): makes `members` (increasing) one class.
    pub fn create_class(&mut self, members: &[Var]) {
        let (&head, rest) = members
            .split_first()
            .expect("a class has at least one member");
        self.set_repr(head, Repr::None);
        let mut prev = head;
        for &member in rest {
            self.set_repr(member, Repr::Node(head));
            self.set_next(prev, Some(member));
            prev = member;
        }
        self.set_next(prev, None);
    }
}
