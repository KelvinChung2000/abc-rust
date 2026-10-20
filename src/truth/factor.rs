//! Algebraic factoring of ISOP covers into factored forms (kitFactor.c, kitSop.c, kitGraph.c)
//! and their AIGs (kitHop.c).
//!
//! After [`Kit_SopCreateInverse`](create_inverse) literal `2v` is the positive literal of
//! `v` and `2v + 1` the negative one. Bit 31 marks cubes during division, which limits the
//! cover to 15 variables.

use std::ops::Not;

use super::isop::{KIT_MEMORY_LIMIT, WordBudget, isop};
use super::to_kit_words;
use crate::aig::{Aig, Lit};

const MARK: u32 = 1 << 31;

fn has_lit(cube: u32, lit: usize) -> bool {
    cube & (1u32 << lit) != 0
}

/// `Kit_CubeContains`.
fn contains(large: u32, small: u32) -> bool {
    large & small == small
}

/// `Kit_CubeSharp`.
fn sharp(cube: u32, mask: u32) -> u32 {
    cube & !mask
}

/// Kit's factoring memory: covers live in storage of [`KIT_MEMORY_LIMIT`] words and ABC
/// dereferences a failed fetch, so exhaustion is fatal.
struct Memory {
    budget: WordBudget,
}

impl Memory {
    fn fetch(&mut self, n_words: usize) {
        let ok = self.budget.fetch(n_words);
        assert!(
            ok || n_words == 0,
            "Kit factoring exceeded {KIT_MEMORY_LIMIT} words of storage ({} used)",
            self.budget.used()
        );
    }
}

/// Possibly complemented reference to a graph node (`Kit_Edge_t`); nodes below the leaf count
/// are the leaves.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Edge {
    pub node: usize,
    pub complemented: bool,
}

impl Not for Edge {
    type Output = Edge;

    fn not(self) -> Edge {
        Edge {
            node: self.node,
            complemented: !self.complemented,
        }
    }
}

/// Non-constant factored form: AND nodes over `num_leaves` leaves.
#[derive(Clone, Debug)]
pub struct Dag {
    pub num_leaves: usize,
    /// Fanin edges of the AND nodes; node `num_leaves + i` is `ands[i]`.
    pub ands: Vec<[Edge; 2]>,
    pub root: Edge,
}

impl Dag {
    /// Port of Kit_GraphCreate (kitGraph.c); the root is set later.
    fn new(num_leaves: usize) -> Dag {
        Dag {
            num_leaves,
            ands: Vec::new(),
            root: Edge {
                node: 0,
                complemented: false,
            },
        }
    }

    /// Port of Kit_GraphAddNodeAnd (kitGraph.c).
    fn add_and(&mut self, edge0: Edge, edge1: Edge) -> Edge {
        self.ands.push([edge0, edge1]);
        Edge {
            node: self.num_leaves + self.ands.len() - 1,
            complemented: false,
        }
    }

    /// Port of Kit_GraphAddNodeOr (kitGraph.c): an AND of the complemented edges, complemented.
    fn add_or(&mut self, edge0: Edge, edge1: Edge) -> Edge {
        self.ands.push([!edge0, !edge1]);
        Edge {
            node: self.num_leaves + self.ands.len() - 1,
            complemented: true,
        }
    }

    /// `Kit_GraphIsVar`.
    pub fn is_var(&self) -> bool {
        self.root.node < self.num_leaves
    }
}

/// A factored form (`Kit_Graph_t`).
#[derive(Clone, Debug)]
pub enum FactoredForm {
    /// `fConst` set; the value of the constant.
    Const(bool),
    Dag(Dag),
}

/// Port of Kit_SopFactor (kitFactor.c): the factored form of the ISOP `cubes`, complemented
/// when `complement` is set and the cover is not constant. The cover occupies the start of
/// Kit's storage, as Kit_TruthIsop leaves it.
pub fn sop_factor(cubes: &[u32], complement: bool, n_vars: usize) -> FactoredForm {
    assert!(
        n_vars < 16,
        "Kit factoring supports at most 15 variables, got {n_vars}"
    );
    if cubes.is_empty() {
        return FactoredForm::Const(false);
    }
    if cubes.len() == 1 && cubes[0] == 0 {
        return FactoredForm::Const(true);
    }
    let mut memory = Memory {
        budget: WordBudget::new(cubes.len()),
    };
    let mut sop = create_inverse(cubes, &mut memory);
    let mut graph = Dag::new(n_vars);
    let root = factor_rec(&mut graph, &mut sop, 2 * n_vars, &mut memory);
    graph.root = if complement { !root } else { root };
    FactoredForm::Dag(graph)
}

/// Port of Kit_SopCreateInverse (kitSop.c): swaps the two literal bits of every variable.
fn create_inverse(cubes: &[u32], memory: &mut Memory) -> Vec<u32> {
    memory.fetch(cubes.len());
    cubes
        .iter()
        .map(|&cube| {
            let mut mask = (cube | (cube >> 1)) & 0x5555_5555;
            mask |= mask << 1;
            cube ^ mask
        })
        .collect()
}

/// Port of Kit_SopFactor_rec (kitFactor.c), Hachtel and Somenzi's generic factoring.
fn factor_rec(graph: &mut Dag, sop: &mut [u32], n_lits: usize, memory: &mut Memory) -> Edge {
    assert!(!sop.is_empty(), "factoring needs a non-empty cover");
    let Some(mut divisor) = sop_divisor(sop, n_lits, memory) else {
        return factor_trivial(graph, sop, n_lits);
    };
    let (mut quotient, _) = divide_internal(sop, &divisor, memory);
    assert!(!quotient.is_empty(), "a kernel divides its cover");
    if quotient.len() == 1 {
        return factor_lf_rec(graph, sop, quotient[0], n_lits, memory);
    }
    make_cube_free(&mut quotient);
    let (new_divisor, mut remainder) = divide_internal(sop, &quotient, memory);
    divisor = new_divisor;
    if is_cube_free(&divisor) {
        let node_div = factor_rec(graph, &mut divisor, n_lits, memory);
        let node_quo = factor_rec(graph, &mut quotient, n_lits, memory);
        let node_and = graph.add_and(node_div, node_quo);
        if remainder.is_empty() {
            return node_and;
        }
        let node_rem = factor_rec(graph, &mut remainder, n_lits, memory);
        return graph.add_or(node_and, node_rem);
    }
    memory.fetch(1);
    let common = common_cube(&divisor);
    factor_lf_rec(graph, sop, common, n_lits, memory)
}

/// Port of Kit_SopFactorLF_rec (kitFactor.c): factoring by the best literal of `simple`.
fn factor_lf_rec(
    graph: &mut Dag,
    sop: &mut [u32],
    simple: u32,
    n_lits: usize,
    memory: &mut Memory,
) -> Edge {
    memory.fetch(1);
    let best = best_literal(sop, n_lits, simple)
        .expect("Kit_SopBestLiteral finds a literal occurring at least twice");
    let divisor = 1u32 << best;
    let (mut quotient, mut remainder) = divide_by_cube(sop, divisor, memory);
    let node_div = factor_trivial_cube(divisor, 0, n_lits);
    let node_quo = factor_rec(graph, &mut quotient, n_lits, memory);
    let node_and = graph.add_and(node_div, node_quo);
    if remainder.is_empty() {
        return node_and;
    }
    let node_rem = factor_rec(graph, &mut remainder, n_lits, memory);
    graph.add_or(node_and, node_rem)
}

/// Port of Kit_SopFactorTrivialCube_rec (kitFactor.c), building a balanced AND of the
/// literals of `cube` in `start..finish`.
fn factor_trivial_cube_rec(graph: &mut Dag, cube: u32, start: usize, finish: usize) -> Edge {
    assert!(cube != 0, "a trivial cube has literals");
    let lits: Vec<usize> = (start..finish).filter(|&i| has_lit(cube, i)).collect();
    let last = *lits.last().expect("the interval holds a literal");
    if lits.len() == 1 {
        return Edge {
            node: last / 2,
            complemented: last % 2 == 1,
        };
    }
    let split = lits[lits.len() / 2];
    let node1 = factor_trivial_cube_rec(graph, cube, start, split);
    let node2 = factor_trivial_cube_rec(graph, cube, split, finish);
    graph.add_and(node1, node2)
}

/// Port of Kit_SopFactorTrivialCube (kitFactor.c) for a single-literal cube, which never
/// creates a node.
fn factor_trivial_cube(cube: u32, start: usize, finish: usize) -> Edge {
    let lits: Vec<usize> = (start..finish).filter(|&i| has_lit(cube, i)).collect();
    assert!(
        lits.len() == 1,
        "the literal divisor is a single-literal cube"
    );
    Edge {
        node: lits[0] / 2,
        complemented: lits[0] % 2 == 1,
    }
}

/// Port of Kit_SopFactorTrivial_rec (kitFactor.c), a balanced OR of balanced ANDs.
fn factor_trivial(graph: &mut Dag, cubes: &[u32], n_lits: usize) -> Edge {
    if cubes.len() == 1 {
        return factor_trivial_cube_rec(graph, cubes[0], 0, n_lits);
    }
    let half = cubes.len() / 2;
    let node1 = factor_trivial(graph, &cubes[..half], n_lits);
    let node2 = factor_trivial(graph, &cubes[half..], n_lits);
    graph.add_or(node1, node2)
}

/// Port of Kit_SopDivideByLiteralQuo (kitSop.c).
fn divide_by_literal_quo(sop: &mut Vec<u32>, lit: usize) {
    sop.retain(|&cube| has_lit(cube, lit));
    for cube in sop.iter_mut() {
        *cube &= !(1u32 << lit);
    }
}

/// Port of Kit_SopDivideByCube (kitSop.c).
fn divide_by_cube(sop: &[u32], divisor: u32, memory: &mut Memory) -> (Vec<u32>, Vec<u32>) {
    memory.fetch(sop.len());
    memory.fetch(sop.len());
    let mut quotient = Vec::new();
    let mut remainder = Vec::new();
    for &cube in sop {
        if contains(cube, divisor) {
            quotient.push(sharp(cube, divisor));
        } else {
            remainder.push(cube);
        }
    }
    (quotient, remainder)
}

/// Port of Kit_SopDivideInternal (kitSop.c): algebraic division, returning the quotient and
/// the remainder.
fn divide_internal(sop: &mut [u32], divisor: &[u32], memory: &mut Memory) -> (Vec<u32>, Vec<u32>) {
    assert!(
        sop.len() >= divisor.len(),
        "the divisor has more cubes than the cover"
    );
    if divisor.len() == 1 {
        return divide_by_cube(sop, divisor[0], memory);
    }
    memory.fetch(sop.len() / divisor.len());
    let find_match = |sop: &[u32], div: u32, quo: u32| {
        sop.iter()
            .position(|&c| c & MARK == 0 && contains(c, div) && quo == sharp(c, div))
    };
    let mut quotient = Vec::new();
    for i in 0..sop.len() {
        let cube = sop[i];
        if cube & MARK != 0 {
            continue;
        }
        let Some(k) = divisor.iter().position(|&div| contains(cube, div)) else {
            continue;
        };
        let quo = sharp(cube, divisor[k]);
        let all_found = divisor
            .iter()
            .enumerate()
            .filter(|&(k2, _)| k2 != k)
            .all(|(_, &div2)| find_match(sop, div2, quo).is_some());
        if !all_found {
            continue;
        }
        quotient.push(quo);
        sop[i] = cube | MARK;
        for (k2, &div2) in divisor.iter().enumerate() {
            if k2 == k {
                continue;
            }
            let i2 = find_match(sop, div2, quo).expect("the matching cube was found above");
            sop[i2] |= MARK;
        }
    }
    let n_rem = sop.len() - quotient.len() * divisor.len();
    memory.fetch(n_rem);
    let mut remainder = Vec::with_capacity(n_rem);
    for cube in sop.iter_mut() {
        if *cube & MARK == 0 {
            remainder.push(*cube);
        } else {
            *cube &= !MARK;
        }
    }
    assert_eq!(
        remainder.len(),
        n_rem,
        "division left an unexpected remainder"
    );
    (quotient, remainder)
}

/// Port of Kit_SopCommonCube (kitSop.c).
fn common_cube(sop: &[u32]) -> u32 {
    sop.iter().fold(u32::MAX, |mask, &cube| mask & cube)
}

/// Port of Kit_SopMakeCubeFree (kitSop.c).
fn make_cube_free(sop: &mut [u32]) {
    let mask = common_cube(sop);
    if mask == 0 {
        return;
    }
    for cube in sop.iter_mut() {
        *cube = sharp(*cube, mask);
    }
}

/// Port of Kit_SopIsCubeFree (kitSop.c).
fn is_cube_free(sop: &[u32]) -> bool {
    common_cube(sop) == 0
}

fn literal_count(sop: &[u32], lit: usize) -> usize {
    sop.iter().filter(|&&cube| has_lit(cube, lit)).count()
}

/// Port of Kit_SopAnyLiteral (kitSop.c).
fn any_literal(sop: &[u32], n_lits: usize) -> Option<usize> {
    (0..n_lits).find(|&i| literal_count(sop, i) > 1)
}

/// Port of Kit_SopWorstLiteral (kitSop.c): the first literal with the fewest (at least
/// two) occurrences.
fn worst_literal(sop: &[u32], n_lits: usize) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for i in 0..n_lits {
        let count = literal_count(sop, i);
        if count < 2 {
            continue;
        }
        if best.is_none_or(|(_, min)| min > count) {
            best = Some((i, count));
        }
    }
    best.map(|(i, _)| i)
}

/// Port of Kit_SopBestLiteral (kitSop.c): the first literal of `mask` with the most (at
/// least two) occurrences.
fn best_literal(sop: &[u32], n_lits: usize, mask: u32) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for i in 0..n_lits {
        if !has_lit(mask, i) {
            continue;
        }
        let count = literal_count(sop, i);
        if count < 2 {
            continue;
        }
        if best.is_none_or(|(_, max)| max < count) {
            best = Some((i, count));
        }
    }
    best.map(|(i, _)| i)
}

/// Port of Kit_SopDivisorZeroKernel_rec (kitSop.c).
fn divisor_zero_kernel_rec(sop: &mut Vec<u32>, n_lits: usize) {
    while let Some(lit) = worst_literal(sop, n_lits) {
        divide_by_literal_quo(sop, lit);
        make_cube_free(sop);
    }
}

/// Port of Kit_SopDivisor (kitSop.c): a level-0 kernel, or `None` when the cover has none.
fn sop_divisor(sop: &[u32], n_lits: usize, memory: &mut Memory) -> Option<Vec<u32>> {
    if sop.len() <= 1 {
        return None;
    }
    any_literal(sop, n_lits)?;
    memory.fetch(sop.len());
    let mut kernel = sop.to_vec();
    divisor_zero_kernel_rec(&mut kernel, n_lits);
    assert!(!kernel.is_empty(), "kerneling keeps at least one cube");
    Some(kernel)
}

/// Port of Kit_TruthToGia (kitHop.c) without hashing: ISOP of the function or its
/// complement, algebraic factoring, then one AND per graph node over `leaves`.
///
/// # Panics
/// If the ISOP exceeds Kit's memory; `&mfs` then dereferences ABC's missing result.
pub fn truth_to_aig(aig: &mut Aig, truth: &[u64], leaves: &[Lit]) -> Lit {
    let n_vars = leaves.len();
    let words = to_kit_words(truth, n_vars);
    let cover = isop(&words, n_vars, true).unwrap_or_else(|| {
        panic!("Kit ISOP of a {n_vars}-variable function exceeded {KIT_MEMORY_LIMIT} words")
    });
    assert!(
        cover.cubes.len() <= 1 << 16,
        "Kit_TruthToGraph rejects covers of more than 65536 cubes ({} cubes)",
        cover.cubes.len()
    );
    let form = sop_factor(&cover.cubes, cover.complemented, n_vars);
    graph_to_aig(aig, &form, leaves)
}

/// Port of Kit_GraphToGia and Kit_GraphToGiaInternal (kitHop.c).
fn graph_to_aig(aig: &mut Aig, form: &FactoredForm, leaves: &[Lit]) -> Lit {
    let dag = match form {
        FactoredForm::Const(value) => return Lit::TRUE.not_cond(!value),
        FactoredForm::Dag(dag) if dag.is_var() => {
            return leaves[dag.root.node].not_cond(dag.root.complemented);
        }
        FactoredForm::Dag(dag) => dag,
    };
    let mut funcs: Vec<Lit> = leaves[..dag.num_leaves].to_vec();
    for &[edge0, edge1] in &dag.ands {
        let a = funcs[edge0.node].not_cond(edge0.complemented);
        let b = funcs[edge1.node].not_cond(edge1.complemented);
        funcs.push(aig.append_and2(a, b));
    }
    let last = *funcs.last().expect("a non-trivial graph has nodes");
    last.not_cond(dag.root.complemented)
}
