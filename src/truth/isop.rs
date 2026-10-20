//! Irredundant sum-of-products from a truth table by Morreale's algorithm (kitIsop.c).
//!
//! A cube holds two bits per variable: bit `2v` marks the negative literal of `v`, bit
//! `2v + 1` the positive one.

use super::{KIT_ELEMENTARY, kit_word_count};

/// Words of intermediate storage Kit allows (`KIT_ISOP_MEM_LIMIT`, `KIT_FACTOR_MEM_LIMIT`).
pub const KIT_MEMORY_LIMIT: usize = 1 << 20;

/// Kit's `Vec_IntFetch` accounting: every fetch consumes words of a fixed capacity and
/// fails once the total exceeds it.
#[derive(Debug)]
pub struct WordBudget {
    used: usize,
}

impl WordBudget {
    pub fn new(used: usize) -> WordBudget {
        WordBudget { used }
    }

    pub fn used(&self) -> usize {
        self.used
    }

    /// Port of Vec_IntFetch (vecInt.h); a zero-word fetch returns no storage, which callers
    /// only request for empty covers.
    pub fn fetch(&mut self, n_words: usize) -> bool {
        if n_words == 0 {
            return false;
        }
        self.used += n_words;
        self.used <= KIT_MEMORY_LIMIT
    }
}

/// A cover and the polarity it implements.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cover {
    pub cubes: Vec<u32>,
    /// `true` when the cubes cover the complement of the function (`Kit_TruthIsop` returns 1).
    pub complemented: bool,
}

impl Cover {
    /// Constant 0 is the empty cover, constant 1 the single empty cube.
    pub fn is_const(&self) -> bool {
        self.cubes.is_empty() || (self.cubes.len() == 1 && self.cubes[0] == 0)
    }
}

#[derive(Clone, Debug)]
struct Sop {
    cubes: Vec<u32>,
    literals: usize,
}

/// Port of Kit_TruthVarInSupport (kitTruth.c).
fn var_in_support(t: &[u32], n_vars: usize, var: usize) -> bool {
    let words = &t[..kit_word_count(n_vars)];
    if var < 5 {
        let shift = 1 << var;
        let neg = !KIT_ELEMENTARY[var];
        return words.iter().any(|&w| (w & neg) != ((w >> shift) & neg));
    }
    let step = 1 << (var - 5);
    words
        .chunks(2 * step)
        .any(|block| block[..step] != block[step..])
}

/// Port of Kit_TruthCofactor0 (kitTruth.c) on one word.
fn cofactor0_word(t: u32, var: usize) -> u32 {
    let low = t & !KIT_ELEMENTARY[var];
    low | (low << (1 << var))
}

/// Port of Kit_TruthCofactor1 (kitTruth.c) on one word.
fn cofactor1_word(t: u32, var: usize) -> u32 {
    let high = t & KIT_ELEMENTARY[var];
    high | (high >> (1 << var))
}

/// Port of Kit_TruthIsop (kitIsop.c). With `try_both`, the complement's cover replaces the
/// function's when it has fewer cubes, or as many cubes and fewer literals. `None` is ABC's
/// -1: the first cover exceeded Kit's memory limit.
pub fn isop(truth: &[u32], n_vars: usize, try_both: bool) -> Option<Cover> {
    assert!(
        n_vars <= 16,
        "Kit ISOP supports at most 16 variables, got {n_vars}"
    );
    let mut budget = WordBudget::new(0);
    let (first, result) = isop_rec(truth, truth, n_vars, &mut budget)?;
    assert_eq!(
        result[..],
        truth[..kit_word_count(n_vars)],
        "ISOP cover differs from the function"
    );
    let constant = first.cubes.is_empty() || (first.cubes.len() == 1 && first.cubes[0] == 0);
    if constant || !try_both {
        return Some(Cover {
            cubes: first.cubes,
            complemented: false,
        });
    }
    let complement: Vec<u32> = truth[..kit_word_count(n_vars)].iter().map(|w| !w).collect();
    if let Some((second, result)) = isop_rec(&complement, &complement, n_vars, &mut budget) {
        assert_eq!(result, complement, "ISOP cover differs from the complement");
        let better = first.cubes.len() > second.cubes.len()
            || (first.cubes.len() == second.cubes.len() && first.literals > second.literals);
        if better {
            return Some(Cover {
                cubes: second.cubes,
                complemented: true,
            });
        }
    }
    Some(Cover {
        cubes: first.cubes,
        complemented: false,
    })
}

/// Port of Kit_TruthIsop_rec (kitIsop.c). Returns the cover of an interval `on <= f <= on_dc`
/// and its function, or `None` when the budget runs out.
fn isop_rec(
    on: &[u32],
    on_dc: &[u32],
    n_vars: usize,
    budget: &mut WordBudget,
) -> Option<(Sop, Vec<u32>)> {
    let n_words_all = kit_word_count(n_vars);
    if !budget.fetch(n_words_all) {
        return None;
    }
    if on[..n_words_all].iter().all(|&w| w == 0) {
        let sop = Sop {
            cubes: Vec::new(),
            literals: 0,
        };
        return Some((sop, vec![0; n_words_all]));
    }
    if on_dc[..n_words_all].iter().all(|&w| w == u32::MAX) {
        if !budget.fetch(1) {
            return None;
        }
        let sop = Sop {
            cubes: vec![0],
            literals: 0,
        };
        return Some((sop, vec![u32::MAX; n_words_all]));
    }
    assert!(
        n_vars > 0,
        "a non-constant interval needs at least one variable"
    );
    let var = (0..n_vars)
        .rev()
        .find(|&v| var_in_support(on, n_vars, v) || var_in_support(on_dc, n_vars, v))
        .expect("a non-constant interval depends on some variable");
    if var < 5 {
        let (sop, word) = isop5_rec(on[0], on_dc[0], var + 1, budget)?;
        return Some((sop, vec![word; n_words_all]));
    }
    let n_words = kit_word_count(var);
    let (on0, on1) = (&on[..n_words], &on[n_words..2 * n_words]);
    let (dc0, dc1) = (&on_dc[..n_words], &on_dc[n_words..2 * n_words]);
    let sharp =
        |a: &[u32], b: &[u32]| -> Vec<u32> { a.iter().zip(b).map(|(x, y)| x & !y).collect() };
    let (sop0, res0) = isop_rec(&sharp(on0, dc1), dc0, var, budget)?;
    let (sop1, res1) = isop_rec(&sharp(on1, dc0), dc1, var, budget)?;
    let rest_on: Vec<u32> = sharp(on0, &res0)
        .iter()
        .zip(sharp(on1, &res1))
        .map(|(x, y)| x | y)
        .collect();
    let rest_dc: Vec<u32> = dc0.iter().zip(dc1).map(|(x, y)| x & y).collect();
    let (sop2, res2) = isop_rec(&rest_on, &rest_dc, var, budget)?;
    let sop = combine(sop0, sop1, sop2, var, budget)?;
    let mut truth = Vec::with_capacity(n_words_all);
    truth.extend(res0.iter().zip(&res2).map(|(x, y)| x | y));
    truth.extend(res1.iter().zip(&res2).map(|(x, y)| x | y));
    let block = truth.clone();
    while truth.len() < n_words_all {
        truth.extend_from_slice(&block);
    }
    Some((sop, truth))
}

/// The cube merge shared by Kit_TruthIsop_rec and Kit_TruthIsop5_rec (kitIsop.c).
fn combine(sop0: Sop, sop1: Sop, sop2: Sop, var: usize, budget: &mut WordBudget) -> Option<Sop> {
    let literals =
        sop0.literals + sop1.literals + sop2.literals + sop0.cubes.len() + sop1.cubes.len();
    let n_cubes = sop0.cubes.len() + sop1.cubes.len() + sop2.cubes.len();
    if !budget.fetch(n_cubes) {
        return None;
    }
    let mut cubes = Vec::with_capacity(n_cubes);
    cubes.extend(sop0.cubes.iter().map(|c| c | (1 << (2 * var))));
    cubes.extend(sop1.cubes.iter().map(|c| c | (1 << (2 * var + 1))));
    cubes.extend(sop2.cubes);
    Some(Sop { cubes, literals })
}

/// Port of Kit_TruthIsop5_rec (kitIsop.c).
fn isop5_rec(on: u32, on_dc: u32, n_vars: usize, budget: &mut WordBudget) -> Option<(Sop, u32)> {
    assert!(n_vars <= 5, "Kit_TruthIsop5_rec takes at most 5 variables");
    assert!(on & !on_dc == 0, "ISOP onset must lie inside the care set");
    if on == 0 {
        let sop = Sop {
            cubes: Vec::new(),
            literals: 0,
        };
        return Some((sop, 0));
    }
    if on_dc == u32::MAX {
        if !budget.fetch(1) {
            return None;
        }
        let sop = Sop {
            cubes: vec![0],
            literals: 0,
        };
        return Some((sop, u32::MAX));
    }
    assert!(
        n_vars > 0,
        "a non-constant interval needs at least one variable"
    );
    let var = (0..n_vars)
        .rev()
        .find(|&v| var_in_support(&[on], 5, v) || var_in_support(&[on_dc], 5, v))
        .expect("a non-constant interval depends on some variable");
    let (on0, on1) = (cofactor0_word(on, var), cofactor1_word(on, var));
    let (dc0, dc1) = (cofactor0_word(on_dc, var), cofactor1_word(on_dc, var));
    let (sop0, res0) = isop5_rec(on0 & !dc1, dc0, var, budget)?;
    let (sop1, res1) = isop5_rec(on1 & !dc0, dc1, var, budget)?;
    let (sop2, res2) = isop5_rec((on0 & !res0) | (on1 & !res1), dc0 & dc1, var, budget)?;
    let sop = combine(sop0, sop1, sop2, var, budget)?;
    Some((
        sop,
        res2 | (res0 & !KIT_ELEMENTARY[var]) | (res1 & KIT_ELEMENTARY[var]),
    ))
}
