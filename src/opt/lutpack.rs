//! Post-mapping LUT-level optimization (`lutpack`):
//! - Support minimization and trivial (constant / buffer / inverter) elimination
//! - Single-fanout LUT collapse, including vacuous-support cancellation
//! - MFFC cone resynthesis into fewer LUTs by recursive Ashenhurst-Curtis decomposition ([`decompose`])
//! - Functional LUT deduplication (identical and complementary truth tables)

use rustc_hash::{FxHashMap, FxHashSet};

use super::decomp::{
    DecompLut, DecompParams, LutInput, decompose, get_bit, min_lut_count, set_bit, stretch,
};
use crate::aig::{Aig, Lit, Var};
use crate::map::{Lut, LutMapping};
use crate::truth::factor::truth_to_aig;
use crate::truth::{cone_truth, elementary, is_const0, is_const1, min_base, word_count};

/// Parameters for [`lutpack`].
#[derive(Copy, Clone, Debug)]
pub struct LutpackParams {
    /// Maximum number of inputs per LUT (e.g., 4 for 4-LUT, 5 for FLUT5, 6 for 6-LUT).
    pub max_lut_size: usize,
    /// Maximum external leaf count of an MFFC cone that is resynthesized.
    pub max_cone_leaves: usize,
    /// Maximum LUTs in a sub-cone of an MFFC that is resynthesized (ABC `lutpack -N`).
    pub max_cone_luts: usize,
    /// Maximum inputs a decomposition LUT may share with the rest of its cone (ABC `lutpack -S`).
    pub shared_vars: usize,
    /// Bound functions one Curtis split may emit: `1` is Ashenhurst, `2` allows column multiplicity 4.
    pub max_bound_functions: usize,
    /// Bound-set checks allowed per cone before the decomposition search gives up.
    pub max_checks: usize,
    /// Rejects a resynthesized cone whose root level exceeds the level of the cone it replaces.
    pub preserve_depth: bool,
}

impl LutpackParams {
    pub fn new(max_lut_size: usize) -> Self {
        LutpackParams {
            max_lut_size,
            max_cone_leaves: (3 * (max_lut_size - 1) + 1).min(10),
            max_cone_luts: if max_lut_size < 6 { 4 } else { 0 },
            shared_vars: 1,
            max_bound_functions: if max_lut_size < 6 { 1 } else { 2 },
            max_checks: 300,
            preserve_depth: false,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum NodeRef {
    Const0,
    Const1,
    Ci(usize),
    Lut(usize),
}

#[derive(Clone, Debug)]
struct LutNode {
    leaves: Vec<NodeRef>,
    truth: Vec<u64>,
    alive: bool,
}

type FailedDecompositions = FxHashMap<(usize, Vec<u64>), usize>;

struct Cone {
    members: Vec<usize>,
    leaves: Vec<NodeRef>,
}

struct Resynthesis {
    leaves: Vec<NodeRef>,
    tree: Vec<DecompLut>,
    removed: Vec<usize>,
}

struct LutGraph {
    n_cis: usize,
    luts: Vec<LutNode>,
    /// Each CO is `(node, complemented)`.
    cos: Vec<(NodeRef, bool)>,
    fanout_counts: Vec<usize>,
}

/// Evaluates a LUT with `lut_truth` over `leaf_tables` (each a truth table over `n_ext` variables).
fn eval_lut_over_ext(lut_truth: &[u64], leaf_tables: &[&[u64]], n_ext: usize) -> Vec<u64> {
    let n_words = word_count(n_ext);
    let mut out = vec![0u64; n_words];
    let n_minterms = 1usize << n_ext;
    for m in 0..n_minterms {
        let w = m / 64;
        let b = m % 64;
        let mut idx = 0usize;
        for (i, &lt) in leaf_tables.iter().enumerate() {
            if (lt[w] >> b) & 1 != 0 {
                idx |= 1 << i;
            }
        }
        if get_bit(lut_truth, idx) {
            set_bit(&mut out, m);
        }
    }
    stretch(&mut out, n_ext);
    out
}

/// Minimizes a LUT's support, deduplicating identical leaves and folding constants in `leaves`.
fn normalize_lut(leaves: &mut Vec<NodeRef>, truth: &mut Vec<u64>) {
    // First check if any leaf is a constant or duplicated; if so, re-evaluate over deduplicated non-const leaves.
    let mut need_eval = false;
    for (i, &l) in leaves.iter().enumerate() {
        if matches!(l, NodeRef::Const0 | NodeRef::Const1) || leaves[..i].contains(&l) {
            need_eval = true;
            break;
        }
    }
    if need_eval {
        let mut unique: Vec<NodeRef> = Vec::with_capacity(leaves.len());
        for &l in leaves.iter() {
            if !matches!(l, NodeRef::Const0 | NodeRef::Const1) && !unique.contains(&l) {
                unique.push(l);
            }
        }
        let n_ext = unique.len();
        let n_words = word_count(n_ext);
        let zero = vec![0u64; n_words];
        let one = vec![u64::MAX; n_words];
        let elems: Vec<Vec<u64>> = (0..n_ext).map(|i| elementary(i, n_words)).collect();
        let tables: Vec<&[u64]> = leaves
            .iter()
            .map(|&l| match l {
                NodeRef::Const0 => zero.as_slice(),
                NodeRef::Const1 => one.as_slice(),
                other => {
                    let pos = unique.iter().position(|&u| u == other).unwrap();
                    elems[pos].as_slice()
                }
            })
            .collect();
        *truth = eval_lut_over_ext(truth, &tables, n_ext);
        *leaves = unique;
    }
    if !leaves.is_empty() {
        min_base(truth, leaves);
        truth.truncate(word_count(leaves.len()));
        stretch(truth, leaves.len());
    } else {
        truth.truncate(1);
        stretch(truth, 0);
    }
}

/// Flip input variable `pos` of `truth` (for `n_vars` variables).
fn flip_input_var(truth: &mut [u64], n_vars: usize, pos: usize) {
    let n_minterms = 1usize << n_vars;
    let n_words = word_count(n_vars);
    let mut flipped = vec![0u64; n_words];
    let mask = 1usize << pos;
    for m in 0..n_minterms {
        if get_bit(truth, m ^ mask) {
            set_bit(&mut flipped, m);
        }
    }
    stretch(&mut flipped, n_vars);
    truth[..n_words].copy_from_slice(&flipped[..n_words]);
}

/// Checks if a single-leaf LUT is a buffer (`false`) or inverter (`true`), or returns `None`.
fn as_unary_polarity(truth: &[u64]) -> Option<bool> {
    let b0 = get_bit(truth, 0);
    let b1 = get_bit(truth, 1);
    match (b0, b1) {
        (false, true) => Some(false),
        (true, false) => Some(true),
        _ => None,
    }
}

impl LutGraph {
    fn from_mapping(aig: &Aig, mapping: &LutMapping) -> LutGraph {
        let n_cis = aig.cis().len();
        let mut lut_of: FxHashMap<Var, usize> = FxHashMap::default();
        // Ensure LUTs are in topological order (sorted by AIG var index).
        let mut sorted_luts: Vec<&Lut> = mapping.luts.iter().collect();
        sorted_luts.sort_by_key(|l| l.root);
        for (idx, lut) in sorted_luts.iter().enumerate() {
            lut_of.insert(lut.root, idx);
        }
        let var_to_ref = |v: Var| -> NodeRef {
            if v == Var::CONST {
                NodeRef::Const0
            } else if let Some(ci) = aig.ci_position(v) {
                NodeRef::Ci(ci)
            } else {
                NodeRef::Lut(lut_of[&v])
            }
        };
        let mut luts = Vec::with_capacity(sorted_luts.len());
        for lut in &sorted_luts {
            let mut leaves: Vec<NodeRef> = lut.leaves.iter().map(|&v| var_to_ref(v)).collect();
            let mut truth = cone_truth(aig, lut.root, &lut.leaves);
            normalize_lut(&mut leaves, &mut truth);
            luts.push(LutNode {
                leaves,
                truth,
                alive: true,
            });
        }
        let cos: Vec<(NodeRef, bool)> = aig
            .cos()
            .iter()
            .map(|&lit| (var_to_ref(lit.var()), lit.is_complemented()))
            .collect();
        let mut g = LutGraph {
            n_cis,
            luts,
            cos,
            fanout_counts: Vec::new(),
        };
        g.recompute_fanouts();
        g
    }

    fn recompute_fanouts(&mut self) {
        self.fanout_counts.clear();
        self.fanout_counts.resize(self.luts.len(), 0);
        // Mark reachable LUTs from COs first and kill unreachable ones.
        let mut reachable = vec![false; self.luts.len()];
        let mut stack: Vec<usize> = Vec::new();
        for &(r, _) in &self.cos {
            if let NodeRef::Lut(i) = r
                && !reachable[i]
            {
                reachable[i] = true;
                stack.push(i);
            }
        }
        while let Some(i) = stack.pop() {
            for &l in &self.luts[i].leaves {
                if let NodeRef::Lut(j) = l
                    && !reachable[j]
                {
                    reachable[j] = true;
                    stack.push(j);
                }
            }
        }
        for (i, lut) in self.luts.iter_mut().enumerate() {
            lut.alive = reachable[i];
        }
        for &(r, _) in &self.cos {
            if let NodeRef::Lut(i) = r {
                self.fanout_counts[i] += 1;
            }
        }
        for i in 0..self.luts.len() {
            if !self.luts[i].alive {
                continue;
            }
            for &l in &self.luts[i].leaves {
                if let NodeRef::Lut(j) = l {
                    self.fanout_counts[j] += 1;
                }
            }
        }
    }

    /// Replaces every reference to `NodeRef::Lut(old)` with `(replacement, flip)`.
    fn substitute_lut(&mut self, old: usize, replacement: NodeRef, flip: bool) {
        let target = NodeRef::Lut(old);
        for (r, c) in &mut self.cos {
            if *r == target {
                *r = replacement;
                if flip {
                    *c = !*c;
                }
            }
        }
        for i in 0..self.luts.len() {
            if !self.luts[i].alive || i == old {
                continue;
            }
            let mut touched = false;
            let n_vars = self.luts[i].leaves.len();
            for pos in 0..n_vars {
                if self.luts[i].leaves[pos] == target {
                    self.luts[i].leaves[pos] = replacement;
                    if flip {
                        flip_input_var(&mut self.luts[i].truth, n_vars, pos);
                    }
                    touched = true;
                }
            }
            if touched {
                let lut = &mut self.luts[i];
                normalize_lut(&mut lut.leaves, &mut lut.truth);
            }
        }
        self.luts[old].alive = false;
    }

    /// Eliminates constant, buffer, and inverter LUTs.
    fn eliminate_trivial(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.luts.len() {
            if !self.luts[i].alive {
                continue;
            }
            let replacement = if is_const0(&self.luts[i].truth) {
                Some((NodeRef::Const0, false))
            } else if is_const1(&self.luts[i].truth) {
                Some((NodeRef::Const1, false))
            } else if self.luts[i].leaves.len() == 1 {
                as_unary_polarity(&self.luts[i].truth).map(|flip| (self.luts[i].leaves[0], flip))
            } else {
                None
            };
            if let Some((rep, flip)) = replacement {
                self.substitute_lut(i, rep, flip);
                changed = true;
            }
        }
        if changed {
            self.recompute_fanouts();
        }
        changed
    }

    /// Collapses single-fanout fanin LUTs into their consumer whenever the resulting essential
    /// support fits in `k` inputs (including vacuous-variable cancellation up to `k + 2`).
    fn collapse_single_fanout(&mut self, k: usize) -> bool {
        let mut changed = false;
        let max_union = (k + 2).min(8);
        for v in 0..self.luts.len() {
            if !self.luts[v].alive {
                continue;
            }
            loop {
                let mut absorbed = false;
                let v_leaves = self.luts[v].leaves.clone();
                for (pos, &leaf) in v_leaves.iter().enumerate() {
                    let NodeRef::Lut(u) = leaf else { continue };
                    if !self.luts[u].alive || self.fanout_counts[u] != 1 {
                        continue;
                    }
                    // Build union of leaves: `(v_leaves \ {u}) U u_leaves`.
                    let mut union: Vec<NodeRef> =
                        Vec::with_capacity(v_leaves.len() + self.luts[u].leaves.len());
                    for (j, &vl) in v_leaves.iter().enumerate() {
                        if j != pos && !union.contains(&vl) {
                            union.push(vl);
                        }
                    }
                    for &ul in &self.luts[u].leaves {
                        if !union.contains(&ul) {
                            union.push(ul);
                        }
                    }
                    if union.len() > max_union {
                        continue;
                    }
                    let n_ext = union.len();
                    let n_words = word_count(n_ext);
                    let elems: Vec<Vec<u64>> = (0..n_ext).map(|i| elementary(i, n_words)).collect();
                    let idx_of = |r: NodeRef| union.iter().position(|&x| x == r).unwrap();
                    let u_tables: Vec<&[u64]> = self.luts[u]
                        .leaves
                        .iter()
                        .map(|&l| elems[idx_of(l)].as_slice())
                        .collect();
                    let u_over_union = eval_lut_over_ext(&self.luts[u].truth, &u_tables, n_ext);
                    let v_tables: Vec<&[u64]> = v_leaves
                        .iter()
                        .enumerate()
                        .map(|(j, &l)| {
                            if j == pos {
                                u_over_union.as_slice()
                            } else {
                                elems[idx_of(l)].as_slice()
                            }
                        })
                        .collect();
                    let mut new_truth = eval_lut_over_ext(&self.luts[v].truth, &v_tables, n_ext);
                    let mut new_leaves = union;
                    normalize_lut(&mut new_leaves, &mut new_truth);
                    if new_leaves.len() <= k {
                        self.luts[v].leaves = new_leaves;
                        self.luts[v].truth = new_truth;
                        self.luts[u].alive = false;
                        self.fanout_counts[u] = 0;
                        // Recompute fanout counts incrementally for accuracy on nested collapses.
                        self.recompute_fanouts();
                        changed = true;
                        absorbed = true;
                        break;
                    }
                }
                if !absorbed {
                    break;
                }
            }
        }
        changed
    }

    fn mffc_members(&self, root: usize) -> FxHashSet<usize> {
        let mut refs = self.fanout_counts.clone();
        let mut members: FxHashSet<usize> = FxHashSet::default();
        let mut stack = vec![root];
        members.insert(root);
        while let Some(u) = stack.pop() {
            for &l in &self.luts[u].leaves {
                if let NodeRef::Lut(j) = l {
                    refs[j] -= 1;
                    if refs[j] == 0 && members.insert(j) {
                        stack.push(j);
                    }
                }
            }
        }
        members
    }

    fn cone_of(&self, root: usize, members: &FxHashSet<usize>) -> Cone {
        fn dfs(
            g: &LutGraph,
            u: usize,
            members: &FxHashSet<usize>,
            visited: &mut FxHashSet<usize>,
            cone: &mut Cone,
        ) {
            if !visited.insert(u) {
                return;
            }
            for &l in &g.luts[u].leaves {
                if let NodeRef::Lut(j) = l
                    && members.contains(&j)
                {
                    dfs(g, j, members, visited, cone);
                } else if !matches!(l, NodeRef::Const0 | NodeRef::Const1)
                    && !cone.leaves.contains(&l)
                {
                    cone.leaves.push(l);
                }
            }
            cone.members.push(u);
        }
        let mut cone = Cone {
            members: Vec::with_capacity(members.len()),
            leaves: Vec::new(),
        };
        dfs(self, root, members, &mut FxHashSet::default(), &mut cone);
        cone
    }

    fn is_fanout_closed(&self, root: usize, members: &[usize]) -> bool {
        members.iter().filter(|&&u| u != root).all(|&u| {
            let target = NodeRef::Lut(u);
            let inner_refs = members
                .iter()
                .filter(|&&w| self.luts[w].leaves.contains(&target))
                .count();
            inner_refs == self.fanout_counts[u]
        })
    }

    fn sub_cones(
        &self,
        root: usize,
        mffc: &FxHashSet<usize>,
        max_luts: usize,
    ) -> Vec<FxHashSet<usize>> {
        let mut seen: FxHashSet<Vec<usize>> = FxHashSet::default();
        let mut stack = vec![vec![root]];
        let mut out = Vec::new();
        while let Some(set) = stack.pop() {
            if set.len() >= 2 && self.is_fanout_closed(root, &set) {
                out.push(set.iter().copied().collect());
            }
            if set.len() == max_luts {
                continue;
            }
            for &u in &set {
                for &l in &self.luts[u].leaves {
                    if let NodeRef::Lut(j) = l
                        && mffc.contains(&j)
                        && !set.contains(&j)
                    {
                        let mut next = set.clone();
                        next.push(j);
                        next.sort_unstable();
                        if seen.insert(next.clone()) {
                            stack.push(next);
                        }
                    }
                }
            }
        }
        out
    }

    fn cone_truth(&self, cone: &Cone) -> (Vec<NodeRef>, Vec<u64>) {
        let mut leaves = cone.leaves.clone();
        let n_ext = leaves.len();
        let n_words = word_count(n_ext);
        let mut tables: FxHashMap<NodeRef, Vec<u64>> = FxHashMap::default();
        tables.insert(NodeRef::Const0, vec![0u64; n_words]);
        tables.insert(NodeRef::Const1, vec![u64::MAX; n_words]);
        for (i, &l) in leaves.iter().enumerate() {
            tables.insert(l, elementary(i, n_words));
        }
        for &u in &cone.members {
            let leaf_slices: Vec<&[u64]> = self.luts[u]
                .leaves
                .iter()
                .map(|l| tables[l].as_slice())
                .collect();
            let t = eval_lut_over_ext(&self.luts[u].truth, &leaf_slices, n_ext);
            tables.insert(NodeRef::Lut(u), t);
        }
        let root = *cone.members.last().unwrap();
        let mut truth = tables.remove(&NodeRef::Lut(root)).unwrap();
        normalize_lut(&mut leaves, &mut truth);
        (leaves, truth)
    }

    fn levels(&self) -> Vec<usize> {
        fn level(g: &LutGraph, u: usize, memo: &mut [Option<usize>]) -> usize {
            if let Some(l) = memo[u] {
                return l;
            }
            let l = 1 + g.luts[u]
                .leaves
                .iter()
                .map(|&leaf| match leaf {
                    NodeRef::Lut(j) => level(g, j, memo),
                    _ => 0,
                })
                .max()
                .unwrap_or(0);
            memo[u] = Some(l);
            l
        }
        let mut memo = vec![None; self.luts.len()];
        (0..self.luts.len())
            .map(|u| {
                if self.luts[u].alive {
                    level(self, u, &mut memo)
                } else {
                    0
                }
            })
            .collect()
    }

    fn tree_root_level(&self, tree: &[DecompLut], leaves: &[NodeRef], levels: &[usize]) -> usize {
        let mut tree_levels: Vec<usize> = Vec::with_capacity(tree.len());
        for lut in tree {
            let l = 1 + lut
                .inputs
                .iter()
                .map(|&input| match input {
                    LutInput::Var(v) => match leaves[v] {
                        NodeRef::Lut(j) => levels[j],
                        _ => 0,
                    },
                    LutInput::Lut(j) => tree_levels[j],
                })
                .max()
                .unwrap_or(0);
            tree_levels.push(l);
        }
        *tree_levels.last().unwrap()
    }

    fn best_resynthesis(
        &self,
        root: usize,
        params: &LutpackParams,
        levels: Option<&[usize]>,
        failed: &mut FailedDecompositions,
    ) -> Option<Resynthesis> {
        let k = params.max_lut_size;
        let mffc = self.mffc_members(root);
        if mffc.len() < 2 {
            return None;
        }
        let mut candidates = vec![mffc.clone()];
        if params.max_cone_luts >= 2 && mffc.len() > 2 {
            candidates.extend(self.sub_cones(
                root,
                &mffc,
                params.max_cone_luts.min(mffc.len() - 1),
            ));
        }
        let mut best: Option<Resynthesis> = None;
        for members in candidates {
            let cone = self.cone_of(root, &members);
            let m = cone.members.len();
            if cone.leaves.is_empty() || cone.leaves.len() > params.max_cone_leaves {
                continue;
            }
            let best_gain = best
                .as_ref()
                .map_or(0, |b| b.removed.len() + 1 - b.tree.len());
            if m <= best_gain + 1 || min_lut_count(cone.leaves.len(), k) + best_gain >= m {
                continue;
            }
            let (leaves, truth) = self.cone_truth(&cone);
            let decomp_params = DecompParams {
                lut_size: k,
                shared_vars: params.shared_vars,
                max_bound_functions: params.max_bound_functions,
                max_luts: m - 1 - best_gain,
                max_checks: params.max_checks,
            };
            let tree = if leaves.len() <= k {
                vec![DecompLut {
                    inputs: (0..leaves.len()).map(LutInput::Var).collect(),
                    truth,
                }]
            } else {
                let key = (leaves.len(), truth);
                if failed
                    .get(&key)
                    .is_some_and(|&max_luts| max_luts >= decomp_params.max_luts)
                {
                    continue;
                }
                let Some(tree) = decompose(&key.1, key.0, &decomp_params) else {
                    failed.insert(key, decomp_params.max_luts);
                    continue;
                };
                tree
            };
            if let Some(levels) = levels
                && self.tree_root_level(&tree, &leaves, levels) > levels[root]
            {
                continue;
            }
            let removed = cone.members.into_iter().filter(|&u| u != root).collect();
            best = Some(Resynthesis {
                leaves,
                tree,
                removed,
            });
        }
        best
    }

    fn apply(&mut self, root: usize, resynthesis: Resynthesis) {
        let Resynthesis {
            leaves: cone_leaves,
            tree,
            removed,
        } = resynthesis;
        let (root_lut, inner) = tree.split_last().unwrap();
        let mut tree_refs: Vec<NodeRef> = Vec::with_capacity(tree.len());
        let resolve = |input: LutInput, tree_refs: &[NodeRef]| match input {
            LutInput::Var(v) => cone_leaves[v],
            LutInput::Lut(j) => tree_refs[j],
        };
        for lut in inner {
            let mut leaves: Vec<NodeRef> =
                lut.inputs.iter().map(|&i| resolve(i, &tree_refs)).collect();
            let mut truth = lut.truth.clone();
            normalize_lut(&mut leaves, &mut truth);
            tree_refs.push(NodeRef::Lut(self.luts.len()));
            self.luts.push(LutNode {
                leaves,
                truth,
                alive: true,
            });
        }
        let mut leaves: Vec<NodeRef> = root_lut
            .inputs
            .iter()
            .map(|&i| resolve(i, &tree_refs))
            .collect();
        let mut truth = root_lut.truth.clone();
        normalize_lut(&mut leaves, &mut truth);
        self.luts[root].leaves = leaves;
        self.luts[root].truth = truth;
        for u in removed {
            self.luts[u].alive = false;
        }
        self.recompute_fanouts();
    }

    fn repack_mffcs(&mut self, params: LutpackParams, failed: &mut FailedDecompositions) -> bool {
        let mut changed = false;
        let mut levels = params.preserve_depth.then(|| self.levels());
        for root in 0..self.luts.len() {
            if !self.luts[root].alive {
                continue;
            }
            let Some(resynthesis) = self.best_resynthesis(root, &params, levels.as_deref(), failed)
            else {
                continue;
            };
            self.apply(root, resynthesis);
            if levels.is_some() {
                levels = Some(self.levels());
            }
            changed = true;
        }
        changed
    }

    /// Merges alive LUTs with identical or complementary functions over the same leaf set.
    fn deduplicate(&mut self) -> bool {
        // Key: (sorted leaves, canonicalized truth table where bit 0 is 0).
        let mut seen: FxHashMap<(Vec<NodeRef>, Vec<u64>), (usize, bool)> = FxHashMap::default();
        let mut merges: Vec<(usize, usize, bool)> = Vec::new();
        for (i, lut) in self.luts.iter().enumerate() {
            if !lut.alive || lut.leaves.is_empty() {
                continue;
            }
            let n_vars = lut.leaves.len();
            let mut order: Vec<usize> = (0..n_vars).collect();
            order.sort_by_key(|&p| lut.leaves[p]);
            let sorted_leaves: Vec<NodeRef> = order.iter().map(|&p| lut.leaves[p]).collect();
            // Permute truth table into sorted leaf order.
            let n_words = word_count(n_vars);
            let mut perm_truth = vec![0u64; n_words];
            for m in 0..(1usize << n_vars) {
                let mut old_m = 0usize;
                for (new_pos, &old_pos) in order.iter().enumerate() {
                    if (m >> new_pos) & 1 != 0 {
                        old_m |= 1 << old_pos;
                    }
                }
                if get_bit(&lut.truth, old_m) {
                    set_bit(&mut perm_truth, m);
                }
            }
            stretch(&mut perm_truth, n_vars);
            let neg = get_bit(&perm_truth, 0);
            if neg {
                for w in &mut perm_truth {
                    *w = !*w;
                }
            }
            let key = (sorted_leaves, perm_truth);
            if let Some(&(prev, prev_neg)) = seen.get(&key) {
                merges.push((i, prev, neg != prev_neg));
            } else {
                seen.insert(key, (i, neg));
            }
        }
        if merges.is_empty() {
            return false;
        }
        for (dup, repr, flip) in merges {
            if self.luts[dup].alive && self.luts[repr].alive {
                self.substitute_lut(dup, NodeRef::Lut(repr), flip);
            }
        }
        self.recompute_fanouts();
        true
    }

    /// Rebuilds a fresh `(Aig, LutMapping)` from the optimized LUT graph.
    fn into_aig_mapping(self) -> (Aig, LutMapping) {
        // Collect alive LUTs in topological order from COs.
        let mut visited = vec![false; self.luts.len()];
        let mut order: Vec<usize> = Vec::new();
        fn dfs(g: &LutGraph, u: usize, visited: &mut [bool], order: &mut Vec<usize>) {
            if visited[u] {
                return;
            }
            visited[u] = true;
            for &l in &g.luts[u].leaves {
                if let NodeRef::Lut(j) = l {
                    dfs(g, j, visited, order);
                }
            }
            order.push(u);
        }
        for &(r, _) in &self.cos {
            if let NodeRef::Lut(i) = r {
                dfs(&self, i, &mut visited, &mut order);
            }
        }

        let mut aig = Aig::new();
        let ci_lits: Vec<Lit> = (0..self.n_cis).map(|_| aig.add_ci()).collect();
        let mut lut_lit: Vec<Option<Lit>> = vec![None; self.luts.len()];
        let mut mapped_luts: Vec<Lut> = Vec::with_capacity(order.len());

        let resolve = |r: NodeRef, lut_lit: &[Option<Lit>]| -> Lit {
            match r {
                NodeRef::Const0 => Lit::FALSE,
                NodeRef::Const1 => Lit::TRUE,
                NodeRef::Ci(i) => ci_lits[i],
                NodeRef::Lut(i) => lut_lit[i].expect("LUT visited in topological order"),
            }
        };

        for &u in &order {
            let node = &self.luts[u];
            let leaf_lits: Vec<Lit> = node.leaves.iter().map(|&r| resolve(r, &lut_lit)).collect();
            let lit = truth_to_aig(&mut aig, &node.truth, &leaf_lits);
            if lit.var() != Var::CONST && !leaf_lits.iter().any(|l| l.var() == lit.var()) {
                mapped_luts.push(Lut {
                    root: lit.var(),
                    leaves: leaf_lits.iter().map(|l| l.var()).collect(),
                });
            }
            lut_lit[u] = Some(lit);
        }

        for &(r, compl) in &self.cos {
            let lit = resolve(r, &lut_lit).not_cond(compl);
            aig.add_co(lit);
        }

        (aig, LutMapping { luts: mapped_luts })
    }
}

/// Runs post-mapping LUT packing/repacking on `(aig, mapping)` for LUTs of at most `params.max_lut_size` inputs.
pub fn lutpack(aig: &Aig, mapping: &LutMapping, params: &LutpackParams) -> (Aig, LutMapping) {
    if mapping.luts.is_empty() {
        return (aig.clone(), mapping.clone());
    }
    let mut graph = LutGraph::from_mapping(aig, mapping);
    let mut failed = FailedDecompositions::default();
    for _ in 0..6 {
        let mut changed = false;
        changed |= graph.eliminate_trivial();
        changed |= graph.collapse_single_fanout(params.max_lut_size);
        changed |= graph.repack_mffcs(*params, &mut failed);
        changed |= graph.deduplicate();
        changed |= graph.eliminate_trivial();
        if !changed {
            break;
        }
    }
    graph.into_aig_mapping()
}
