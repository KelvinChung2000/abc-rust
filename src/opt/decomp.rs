//! Recursive Ashenhurst-Curtis decomposition of a completely specified function into a tree of
//! K-LUTs whose bound sets may share inputs with the free set, as in ABC `lutpack`
//! (`src/opt/lpk`). A split emits one bound function for column multiplicity 2, or two for
//! column multiplicity 3 or 4.

use crate::truth::{swap_vars, word_count};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum LutInput {
    Var(usize),
    Lut(usize),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DecompLut {
    pub inputs: Vec<LutInput>,
    pub truth: Vec<u64>,
}

#[derive(Copy, Clone, Debug)]
pub struct DecompParams {
    pub lut_size: usize,
    pub shared_vars: usize,
    pub max_bound_functions: usize,
    pub max_luts: usize,
    pub max_checks: usize,
}

/// Decomposes `truth` over `n_vars` inputs into at most `params.max_luts` LUTs, in topological
/// order with the root last. Returns `None` when no tree is found within `params.max_checks`
/// bound-set checks.
pub fn decompose(truth: &[u64], n_vars: usize, params: &DecompParams) -> Option<Vec<DecompLut>> {
    assert!(
        (2..=6).contains(&params.lut_size),
        "LUT size {} is outside 2..=6",
        params.lut_size
    );
    assert!(
        (1..=2).contains(&params.max_bound_functions),
        "{} bound functions is outside 1..=2",
        params.max_bound_functions
    );
    let mut search = Search {
        params,
        checks: 0,
        luts: Vec::new(),
    };
    let inputs = (0..n_vars).map(LutInput::Var).collect();
    let table = truth[..word_count(n_vars)].to_vec();
    search
        .run(table, inputs, params.max_luts)
        .then_some(search.luts)
}

pub(crate) fn stretch(words: &mut Vec<u64>, n_vars: usize) {
    words.resize(word_count(n_vars), 0);
    if n_vars < 6 {
        let bits = 1usize << n_vars;
        let mut w = words[0] & ((1u64 << bits) - 1);
        let mut step = bits;
        while step < 64 {
            w |= w << step;
            step <<= 1;
        }
        words[0] = w;
    }
}

#[inline]
pub(crate) fn get_bit(words: &[u64], bit: usize) -> bool {
    (words[bit / 64] >> (bit % 64)) & 1 != 0
}

#[inline]
pub(crate) fn set_bit(words: &mut [u64], bit: usize) {
    words[bit / 64] |= 1u64 << (bit % 64);
}

pub(crate) fn min_lut_count(n_vars: usize, lut_size: usize) -> usize {
    (n_vars - 1).div_ceil(lut_size - 1)
}

struct Search<'a> {
    params: &'a DecompParams,
    checks: usize,
    luts: Vec<DecompLut>,
}

impl Search<'_> {
    fn run(&mut self, truth: Vec<u64>, inputs: Vec<LutInput>, budget: usize) -> bool {
        let n = inputs.len();
        let k = self.params.lut_size;
        if n <= k {
            if budget == 0 {
                return false;
            }
            self.luts.push(DecompLut { inputs, truth });
            return true;
        }
        if min_lut_count(n, k) > budget {
            return false;
        }
        for b in (2..=k).rev() {
            for s in 0..=self.params.shared_vars.min(k - b) {
                for bound in masks(n, b) {
                    for shared in masks(n, s).into_iter().filter(|&m| m & bound == 0) {
                        if self.checks == self.params.max_checks {
                            return false;
                        }
                        self.checks += 1;
                        let allow_two =
                            self.params.max_bound_functions == 2 && b >= 3 && budget >= 3;
                        let Some(split) =
                            BoundSplit::find(&truth, n, bound, shared).or_else(|| {
                                allow_two
                                    .then(|| BoundSplit::find_two(&truth, n, bound, shared))
                                    .flatten()
                            })
                        else {
                            continue;
                        };
                        let mark = self.luts.len();
                        let g_inputs: Vec<LutInput> =
                            split.g_vars.iter().map(|&v| inputs[v]).collect();
                        let g_count = split.g.len();
                        for g in split.g {
                            self.luts.push(DecompLut {
                                inputs: g_inputs.clone(),
                                truth: g,
                            });
                        }
                        let h_inputs = (mark..mark + g_count)
                            .map(LutInput::Lut)
                            .chain(split.h_vars.iter().map(|&v| inputs[v]))
                            .collect();
                        if self.run(split.h, h_inputs, budget - g_count) {
                            return true;
                        }
                        self.luts.truncate(mark);
                    }
                }
            }
        }
        false
    }
}

fn masks(n: usize, ones: usize) -> Vec<u32> {
    if ones == 0 {
        return vec![0];
    }
    let limit = 1u32 << n;
    let mut out = Vec::new();
    let mut mask = (1u32 << ones) - 1;
    while mask < limit {
        out.push(mask);
        let low = mask & mask.wrapping_neg();
        let ripple = mask + low;
        mask = (((ripple ^ mask) >> 2) / low) | ripple;
    }
    out
}

fn vars_of(mask: u32, n: usize) -> impl Iterator<Item = usize> {
    (0..n).filter(move |&v| mask >> v & 1 != 0)
}

fn permute(truth: &[u64], n: usize, order: &[usize]) -> Vec<u64> {
    let mut table = truth.to_vec();
    let mut var_at: Vec<usize> = (0..n).collect();
    let mut pos_of: Vec<usize> = (0..n).collect();
    for (p, &v) in order.iter().enumerate() {
        let q = pos_of[v];
        if q != p {
            swap_vars(&mut table, n, p, q);
            let displaced = var_at[p];
            var_at[p] = v;
            var_at[q] = displaced;
            pos_of[v] = p;
            pos_of[displaced] = q;
        }
    }
    table
}

struct BoundSplit {
    g_vars: Vec<usize>,
    g: Vec<Vec<u64>>,
    h_vars: Vec<usize>,
    h: Vec<u64>,
}

impl BoundSplit {
    fn find(truth: &[u64], n: usize, bound: u32, shared: u32) -> Option<BoundSplit> {
        let b = bound.count_ones() as usize;
        let s = shared.count_ones() as usize;
        let free = !(bound | shared) & ((1u32 << n) - 1);
        let order: Vec<usize> = vars_of(bound, n)
            .chain(vars_of(shared, n))
            .chain(vars_of(free, n))
            .collect();
        let table = permute(truth, n, &order);
        let chunk_mask = if b == 6 {
            u64::MAX
        } else {
            (1u64 << (1 << b)) - 1
        };
        let chunk = |row: usize| -> u64 {
            let offset = row << b;
            (table[offset / 64] >> (offset % 64)) & chunk_mask
        };
        let shared_mask = (1usize << s) - 1;
        let rows = 1usize << (n - b);
        let mut patterns: Vec<Option<u64>> = vec![None; 1 << s];
        for row in 0..rows {
            let c = chunk(row);
            if c == 0 || c == chunk_mask {
                continue;
            }
            match patterns[row & shared_mask] {
                None => patterns[row & shared_mask] = Some(c),
                Some(p) if c == p || c == !p & chunk_mask => {}
                Some(_) => return None,
            }
        }
        if patterns.iter().all(Option::is_none) {
            return None;
        }
        let mut g = vec![0u64; word_count(b + s)];
        for (assignment, pattern) in patterns.iter().enumerate() {
            let offset = assignment << b;
            g[offset / 64] |= pattern.unwrap_or(0) << (offset % 64);
        }
        stretch(&mut g, b + s);
        let mut h = vec![0u64; word_count(n - b + 1)];
        for row in 0..rows {
            let c = chunk(row);
            let (when_g0, when_g1) = match c {
                0 => (false, false),
                _ if c == chunk_mask => (true, true),
                _ if Some(c) == patterns[row & shared_mask] => (false, true),
                _ => (true, false),
            };
            if when_g0 {
                set_bit(&mut h, row << 1);
            }
            if when_g1 {
                set_bit(&mut h, row << 1 | 1);
            }
        }
        stretch(&mut h, n - b + 1);
        Some(BoundSplit {
            g_vars: order[..b + s].to_vec(),
            g: vec![g],
            h_vars: order[b..].to_vec(),
            h,
        })
    }

    fn find_two(truth: &[u64], n: usize, bound: u32, shared: u32) -> Option<BoundSplit> {
        let b = bound.count_ones() as usize;
        let s = shared.count_ones() as usize;
        let r = n - b - s;
        let free = !(bound | shared) & ((1u32 << n) - 1);
        let order: Vec<usize> = vars_of(bound, n)
            .chain(vars_of(shared, n))
            .chain(vars_of(free, n))
            .collect();
        let table = permute(truth, n, &order);
        let column = |x: usize, a: usize| -> Vec<u64> {
            let mut col = vec![0u64; (1usize << r).div_ceil(64)];
            for row in 0..1usize << r {
                if get_bit(&table, x | a << b | row << (b + s)) {
                    set_bit(&mut col, row);
                }
            }
            col
        };
        let mut classes: Vec<Vec<Vec<u64>>> = Vec::with_capacity(1 << s);
        let mut class_of = vec![0usize; 1 << (b + s)];
        for a in 0..1usize << s {
            let mut seen: Vec<Vec<u64>> = Vec::with_capacity(4);
            for x in 0..1usize << b {
                let col = column(x, a);
                let class = match seen.iter().position(|c| *c == col) {
                    Some(class) => class,
                    None if seen.len() == 4 => return None,
                    None => {
                        seen.push(col);
                        seen.len() - 1
                    }
                };
                class_of[x | a << b] = class;
            }
            classes.push(seen);
        }
        if classes.iter().all(|seen| seen.len() <= 2) {
            return None;
        }
        let g: Vec<Vec<u64>> = (0..2)
            .map(|bit| {
                let mut g = vec![0u64; word_count(b + s)];
                for (index, &class) in class_of.iter().enumerate() {
                    if class >> bit & 1 != 0 {
                        set_bit(&mut g, index);
                    }
                }
                stretch(&mut g, b + s);
                g
            })
            .collect();
        let mut h = vec![0u64; word_count(r + s + 2)];
        for (a, seen) in classes.iter().enumerate() {
            for (code, col) in seen.iter().enumerate() {
                for row in 0..1usize << r {
                    if get_bit(col, row) {
                        set_bit(&mut h, code | a << 2 | row << (2 + s));
                    }
                }
            }
        }
        stretch(&mut h, r + s + 2);
        Some(BoundSplit {
            g_vars: order[..b + s].to_vec(),
            g,
            h_vars: order[b..].to_vec(),
            h,
        })
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::truth::elementary;

    fn eval_tree(luts: &[DecompLut], n_vars: usize) -> Vec<u64> {
        let mut out = vec![0u64; word_count(n_vars)];
        for minterm in 0..1usize << n_vars {
            let mut values: Vec<bool> = Vec::with_capacity(luts.len());
            for lut in luts {
                let index = lut
                    .inputs
                    .iter()
                    .enumerate()
                    .fold(0usize, |acc, (i, input)| {
                        let bit = match *input {
                            LutInput::Var(v) => minterm >> v & 1 != 0,
                            LutInput::Lut(j) => values[j],
                        };
                        acc | usize::from(bit) << i
                    });
                values.push(get_bit(&lut.truth, index));
            }
            if *values.last().unwrap() {
                set_bit(&mut out, minterm);
            }
        }
        stretch(&mut out, n_vars);
        out
    }

    fn table(n_vars: usize, f: impl Fn(&[u64]) -> Vec<u64>) -> Vec<u64> {
        let vars: Vec<u64> = (0..n_vars)
            .flat_map(|v| elementary(v, word_count(n_vars)))
            .collect();
        f(&vars)
    }

    fn mux4(n: usize) -> Vec<u64> {
        table(n, |v| {
            let w = word_count(n);
            let x = |i: usize| &v[i * w..(i + 1) * w];
            (0..w)
                .map(|j| {
                    let (s0, s1) = (x(0)[j], x(1)[j]);
                    (!s1 & !s0 & x(2)[j])
                        | (!s1 & s0 & x(3)[j])
                        | (s1 & !s0 & x(4)[j])
                        | (s1 & s0 & x(5)[j])
                })
                .collect()
        })
    }

    fn and_or_chain(n: usize) -> Vec<u64> {
        table(n, |v| {
            let w = word_count(n);
            (0..w)
                .map(|j| {
                    (1..n).fold(v[j], |acc, i| {
                        if i % 2 == 1 {
                            acc & v[i * w + j]
                        } else {
                            acc ^ v[i * w + j]
                        }
                    })
                })
                .collect()
        })
    }

    fn and_or_parity_select(n: usize) -> Vec<u64> {
        table(n, |v| {
            let w = word_count(n);
            let x = |i: usize| &v[i * w..(i + 1) * w];
            (0..w)
                .map(|j| {
                    let (all, parity) = (x(0)[j] & x(1)[j] & x(2)[j], x(0)[j] ^ x(1)[j] ^ x(2)[j]);
                    (all & x(3)[j]) | (parity & x(4)[j]) | (x(5)[j] & x(6)[j])
                })
                .collect()
        })
    }

    #[rstest]
    #[case::mux4_needs_shared_select(mux4(6), 6, 4, 1, 1, 2)]
    #[case::chain10_into_three_lut4(and_or_chain(10), 10, 4, 0, 1, 3)]
    #[case::chain13_into_four_lut4(and_or_chain(13), 13, 4, 0, 1, 4)]
    #[case::chain11_into_two_lut6(and_or_chain(11), 11, 6, 0, 1, 2)]
    #[case::three_column_classes_need_two_bound_functions(and_or_parity_select(7), 7, 4, 0, 2, 4)]
    fn decomposition_recomposes_to_input(
        #[case] truth: Vec<u64>,
        #[case] n_vars: usize,
        #[case] lut_size: usize,
        #[case] shared_vars: usize,
        #[case] max_bound_functions: usize,
        #[case] max_luts: usize,
    ) {
        let params = DecompParams {
            lut_size,
            shared_vars,
            max_bound_functions,
            max_luts,
            max_checks: 100_000,
        };
        let luts = decompose(&truth, n_vars, &params).expect("decomposition exists");
        assert!(luts.len() <= max_luts);
        assert!(luts.iter().all(|lut| lut.inputs.len() <= lut_size));
        assert_eq!(eval_tree(&luts, n_vars), truth);
    }

    #[rstest]
    #[case::mux4_without_shared_select(mux4(6), 6, 0, 2, 2)]
    #[case::three_column_classes_with_one_bound_function(and_or_parity_select(7), 7, 0, 1, 4)]
    fn decomposition_is_absent_within_budget(
        #[case] truth: Vec<u64>,
        #[case] n_vars: usize,
        #[case] shared_vars: usize,
        #[case] max_bound_functions: usize,
        #[case] max_luts: usize,
    ) {
        let params = DecompParams {
            lut_size: 4,
            shared_vars,
            max_bound_functions,
            max_luts,
            max_checks: 100_000,
        };
        assert_eq!(decompose(&truth, n_vars, &params), None);
    }
}
