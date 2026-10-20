//! Truth tables (misc/util/utilTruth.h) and the ISOP and factoring of ABC's computation kit
//! (bool/kit).
//!
//! A function of `n` variables occupies [`word_count`]`(n)` 64-bit words; minterm `m` is
//! bit `m % 64` of word `m / 64`. Below six variables the single word repeats its
//! `2^n`-bit pattern (ABC's stretched form), so every table is also a valid table over
//! more variables that it does not depend on. Kit works on 32-bit words instead
//! ([`kit_word_count`]).

pub mod factor;
pub mod isop;

use rustc_hash::FxHashMap;

use crate::aig::{Aig, Lit, Node, Var};

/// Elementary functions of variables 0..6 within one word (ABC's `s_Truths6`).
pub const ELEMENTARY6: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// `[i][j]` for `i < j`: masks of the minterms that keep their place, move up and move
/// down when variables `i` and `j` swap (ABC's `s_PPMasks`).
const SWAP_MASKS: [[[u64; 3]; 6]; 6] = swap_masks();

const fn swap_masks() -> [[[u64; 3]; 6]; 6] {
    let mut masks = [[[0u64; 3]; 6]; 6];
    let mut i = 0;
    while i < 6 {
        let mut j = i + 1;
        while j < 6 {
            let mut m = 0;
            while m < 64 {
                let bi = (m >> i) & 1;
                let bj = (m >> j) & 1;
                let kind = if bi == bj {
                    0
                } else if bi == 1 {
                    1
                } else {
                    2
                };
                masks[i][j][kind] |= 1u64 << m;
                m += 1;
            }
            j += 1;
        }
        i += 1;
    }
    masks
}

/// Port of Abc_Truth6WordNum (utilTruth.h).
pub fn word_count(n_vars: usize) -> usize {
    if n_vars <= 6 { 1 } else { 1 << (n_vars - 6) }
}

/// Elementary 32-bit truth tables of variables 0..5, which Kit and `Vec_PtrAllocTruthTables`
/// repeat in every word.
pub const KIT_ELEMENTARY: [u32; 5] = [
    0xAAAA_AAAA,
    0xCCCC_CCCC,
    0xF0F0_F0F0,
    0xFF00_FF00,
    0xFFFF_0000,
];

/// Port of Kit_TruthWordNum (kit.h).
pub fn kit_word_count(n_vars: usize) -> usize {
    if n_vars <= 5 { 1 } else { 1 << (n_vars - 5) }
}

/// The 32-bit words Kit reads from a 64-bit table on a little-endian host.
pub fn to_kit_words(truth: &[u64], n_vars: usize) -> Vec<u32> {
    assert!(
        truth.len() >= word_count(n_vars),
        "truth table of {} words is too short for {n_vars} variables",
        truth.len()
    );
    truth
        .iter()
        .flat_map(|&w| [w as u32, (w >> 32) as u32])
        .take(kit_word_count(n_vars))
        .collect()
}

/// Port of Abc_TtElemInit (utilTruth.h) for one variable.
pub fn elementary(var: usize, n_words: usize) -> Vec<u64> {
    (0..n_words)
        .map(|k| {
            if var < 6 {
                ELEMENTARY6[var]
            } else if k & (1 << (var - 6)) != 0 {
                u64::MAX
            } else {
                0
            }
        })
        .collect()
}

/// Port of Abc_TtIsConst0 (utilTruth.h).
pub fn is_const0(t: &[u64]) -> bool {
    t.iter().all(|&w| w == 0)
}

/// Port of Abc_TtIsConst1 (utilTruth.h).
pub fn is_const1(t: &[u64]) -> bool {
    t.iter().all(|&w| w == u64::MAX)
}

/// Port of Abc_Tt6HasVar (utilTruth.h).
fn has_var6(t: u64, var: usize) -> bool {
    let neg = !ELEMENTARY6[var];
    ((t >> (1 << var)) & neg) != (t & neg)
}

/// Port of Abc_TtHasVar (utilTruth.h).
pub fn has_var(t: &[u64], n_vars: usize, var: usize) -> bool {
    assert!(
        var < n_vars,
        "variable {var} out of range for {n_vars} variables"
    );
    if n_vars <= 6 {
        return has_var6(t[0], var);
    }
    let words = &t[..word_count(n_vars)];
    if var < 6 {
        let shift = 1 << var;
        let neg = !ELEMENTARY6[var];
        return words.iter().any(|&w| ((w >> shift) & neg) != (w & neg));
    }
    let step = 1 << (var - 6);
    words
        .chunks(2 * step)
        .any(|block| block[..step] != block[step..])
}

/// Port of Abc_Tt6SwapVars (utilTruth.h).
fn swap_vars6(t: u64, i: usize, j: usize) -> u64 {
    let [keep, up, down] = SWAP_MASKS[i][j];
    let shift = (1 << j) - (1 << i);
    (t & keep) | ((t & up) << shift) | ((t & down) >> shift)
}

/// Port of Abc_TtSwapVars (utilTruth.h).
pub fn swap_vars(t: &mut [u64], n_vars: usize, i: usize, j: usize) {
    if i == j {
        return;
    }
    let (i, j) = if j < i { (j, i) } else { (i, j) };
    assert!(
        j < n_vars,
        "swap of variables {i} and {j} out of range for {n_vars}"
    );
    if n_vars <= 6 {
        t[0] = swap_vars6(t[0], i, j);
        return;
    }
    let n_words = word_count(n_vars);
    if j <= 5 {
        for w in &mut t[..n_words] {
            *w = swap_vars6(*w, i, j);
        }
        return;
    }
    let j_step = word_count(j);
    if i <= 5 {
        let shift = 1 << i;
        let mask = ELEMENTARY6[i];
        for block in t[..n_words].chunks_mut(2 * j_step) {
            for k in 0..j_step {
                let low_to_high = (block[k] & mask) >> shift;
                let high_to_low = (block[k + j_step] << shift) & mask;
                block[k] = (block[k] & !mask) | high_to_low;
                block[k + j_step] = (block[k + j_step] & mask) | low_to_high;
            }
        }
        return;
    }
    let i_step = word_count(i);
    for block in t[..n_words].chunks_mut(2 * j_step) {
        for base in (0..j_step).step_by(2 * i_step) {
            for k in 0..i_step {
                block.swap(i_step + base + k, j_step + base + k);
            }
        }
    }
}

/// Port of Abc_TtMinBase (utilTruth.h): moves the support variables of `t` to the lowest
/// positions, compacts `vars` the same way and truncates it to the support size.
pub fn min_base<T: Copy>(t: &mut [u64], vars: &mut Vec<T>) -> usize {
    let n_vars = vars.len();
    let mut k = 0;
    for i in 0..n_vars {
        if !has_var(t, n_vars, i) {
            continue;
        }
        if k < i {
            vars[k] = vars[i];
            swap_vars(t, n_vars, k, i);
        }
        k += 1;
    }
    vars.truncate(k);
    k
}

/// Port of Gia_ObjComputeTruthTableCut (giaTruth.c): the function of `root` over `leaves`,
/// leaf `i` being variable `i`.
///
/// # Panics
/// If the cone of `root` reaches a CI that is not a leaf.
pub fn cone_truth(aig: &Aig, root: Var, leaves: &[Var]) -> Vec<u64> {
    let n_words = word_count(leaves.len());
    if let Some(index) = leaves.iter().position(|&leaf| leaf == root) {
        return elementary(index, n_words);
    }
    if root == Var::CONST {
        return vec![0; n_words];
    }
    let mut tables: FxHashMap<Var, Vec<u64>> = leaves
        .iter()
        .enumerate()
        .map(|(i, &leaf)| (leaf, elementary(i, n_words)))
        .collect();
    tables.insert(Var::CONST, vec![0; n_words]);
    // Post-order DFS; a var is expanded once its fanins have tables.
    let mut stack = vec![(root, false)];
    while let Some((var, expanded)) = stack.pop() {
        if tables.contains_key(&var) {
            continue;
        }
        let Node::And { fanin0, fanin1 } = aig.node(var) else {
            panic!("cone of {root:?} reaches {var:?}, which is neither an AND nor a cut leaf");
        };
        if expanded {
            let table = {
                let read = |lit: Lit| -> Vec<u64> {
                    let base = &tables[&lit.var()];
                    if lit.is_complemented() {
                        base.iter().map(|w| !w).collect()
                    } else {
                        base.clone()
                    }
                };
                let (a, b) = (read(fanin0), read(fanin1));
                a.iter().zip(&b).map(|(x, y)| x & y).collect()
            };
            tables.insert(var, table);
        } else {
            stack.push((var, true));
            stack.push((fanin1.var(), false));
            stack.push((fanin0.var(), false));
        }
    }
    tables.remove(&root).expect("root table was just computed")
}
