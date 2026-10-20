//! Traversal ids and an explicit-stack DFS that reproduces ABC's recursive visit orders without
//! recursing to AIG depth.

use crate::aig::Var;

/// ABC's `TravId` marks: O(1) reset by bumping the current id.
#[derive(Clone, Debug)]
pub(crate) struct TravIds {
    ids: Vec<u32>,
    current: u32,
}

impl TravIds {
    pub fn new(num_vars: usize) -> TravIds {
        TravIds {
            ids: vec![0; num_vars],
            current: 0,
        }
    }

    /// Grows the table for vars created after construction.
    pub fn ensure(&mut self, num_vars: usize) {
        if self.ids.len() < num_vars {
            self.ids.resize(num_vars, 0);
        }
    }

    /// Port of Aig_ManIncrementTravId (aigUtil.c).
    pub fn increment(&mut self) {
        self.current = self
            .current
            .checked_add(1)
            .expect("traversal id overflowed u32");
    }

    pub fn is_current(&self, var: Var) -> bool {
        self.ids[var.index()] == self.current
    }

    pub fn is_previous(&self, var: Var) -> bool {
        self.ids[var.index()] + 1 == self.current
    }

    pub fn set_current(&mut self, var: Var) {
        self.ids[var.index()] = self.current;
    }
}

/// One recursive ABC traversal expressed as callbacks.
///
/// `enter` runs when the recursion would be called on a var and returns whether to descend into
/// its children; it is evaluated lazily, so a child is tested only after the previous child's
/// whole subtree is done, as in the C recursion. `exit` runs after all children.
pub(crate) trait Dfs {
    fn enter(&mut self, var: Var) -> bool;
    fn children(&self, var: Var) -> [Option<Var>; 3];
    fn exit(&mut self, var: Var);
}

pub(crate) fn run_dfs(state: &mut impl Dfs, root: Var) {
    if !state.enter(root) {
        return;
    }
    let mut stack: Vec<(Var, [Option<Var>; 3], usize)> = vec![(root, state.children(root), 0)];
    while let Some(frame) = stack.last_mut() {
        let (var, children, next) = *frame;
        if next == children.len() {
            stack.pop();
            state.exit(var);
            continue;
        }
        frame.2 += 1;
        if let Some(child) = children[next]
            && state.enter(child)
        {
            stack.push((child, state.children(child), 0));
        }
    }
}
