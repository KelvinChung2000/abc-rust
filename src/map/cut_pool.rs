//! Priority cuts of every AND with their truth tables, for a consumer that selects among
//! cuts itself (structure-aware packing) instead of taking one LUT mapping. Cuts are ranked
//! by area flow under unit LUT area; a dominated cut is never kept.

use thiserror::Error;

use crate::aig::{Aig, Var};
use crate::map::cuts::Cut;
use crate::truth::cone_truth;

/// Largest cut whose truth table fits one 64-bit word.
pub const MAX_POOL_LEAVES: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CutPoolParams {
    pub max_leaves: usize,
    pub cuts_per_node: usize,
}

#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum CutPoolError {
    #[error("max_leaves is {max_leaves}; a cut pool holds cuts of 2 to {MAX_POOL_LEAVES} leaves")]
    MaxLeaves { max_leaves: usize },
    #[error("cuts_per_node is 0; keep at least one cut per node")]
    CutsPerNode,
}

#[derive(Clone, PartialEq, Debug)]
pub struct PoolCut {
    leaves: Vec<Var>,
    truth: u64,
    area_flow: f32,
}

impl PoolCut {
    /// Sorted ascending, without duplicates.
    pub fn leaves(&self) -> &[Var] {
        &self.leaves
    }

    /// Minterm `m` is bit `m`, leaf `i` being variable `i`; below six leaves the pattern repeats.
    pub fn truth(&self) -> u64 {
        self.truth
    }

    pub fn area_flow(&self) -> f32 {
        self.area_flow
    }
}

#[derive(Clone, Debug)]
pub struct CutPool {
    cuts: Vec<Vec<PoolCut>>,
}

impl CutPool {
    /// Non-trivial cuts of `var`, best area flow first; empty for a CI or the constant.
    pub fn cuts(&self, var: Var) -> &[PoolCut] {
        &self.cuts[var.index()]
    }

    pub fn num_cuts(&self) -> usize {
        self.cuts.iter().map(Vec::len).sum()
    }
}

/// Enumerates up to `cuts_per_node` cuts of at most `max_leaves` leaves per AND of `aig`.
pub fn cut_pool(aig: &Aig, params: &CutPoolParams) -> Result<CutPool, CutPoolError> {
    if !(2..=MAX_POOL_LEAVES).contains(&params.max_leaves) {
        return Err(CutPoolError::MaxLeaves {
            max_leaves: params.max_leaves,
        });
    }
    if params.cuts_per_node == 0 {
        return Err(CutPoolError::CutsPerNode);
    }
    let fanout = aig.fanout_counts();
    let mut flow = vec![0.0f32; aig.num_vars()];
    let mut sets: Vec<Vec<Cut>> = vec![Vec::new(); aig.num_vars()];
    let mut cuts: Vec<Vec<PoolCut>> = vec![Vec::new(); aig.num_vars()];
    let fanin_cuts = |sets: &[Vec<Cut>], var: Var| -> Vec<Cut> {
        if var == Var::CONST {
            return vec![Cut::empty()];
        }
        let own = sets[var.index()].iter().copied();
        own.chain(std::iter::once(Cut::trivial(var))).collect()
    };
    for var in aig.and_vars() {
        let (fanin0, fanin1) = aig.fanins(var);
        let right = fanin_cuts(&sets, fanin1.var());
        let mut merged: Vec<Cut> = fanin_cuts(&sets, fanin0.var())
            .iter()
            .flat_map(|a| right.iter().filter_map(|b| a.merge(b, params.max_leaves)))
            .collect();
        merged.sort_unstable_by_key(|cut| (cut.len(), cut.leaves().to_vec()));
        merged.dedup();
        let mut kept: Vec<(f32, Cut)> = Vec::new();
        for cut in merged {
            if cut.len() < 2 || kept.iter().any(|(_, k)| k.dominates(&cut)) {
                continue;
            }
            let leaf_flow: f32 = cut
                .leaves()
                .iter()
                .map(|leaf| flow[leaf.index()] / fanout[leaf.index()].max(1) as f32)
                .sum();
            kept.push((1.0 + leaf_flow, cut));
        }
        kept.sort_by(|(fa, a), (fb, b)| {
            fa.total_cmp(fb)
                .then(a.len().cmp(&b.len()))
                .then(a.leaves().cmp(b.leaves()))
        });
        kept.truncate(params.cuts_per_node);
        flow[var.index()] = kept.first().map_or(1.0, |(f, _)| *f);
        cuts[var.index()] = kept
            .iter()
            .map(|(area_flow, cut)| PoolCut {
                leaves: cut.leaves().to_vec(),
                truth: cone_truth(aig, var, cut.leaves())[0],
                area_flow: *area_flow,
            })
            .collect();
        sets[var.index()] = kept.into_iter().map(|(_, cut)| cut).collect();
    }
    Ok(CutPool { cuts })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aig::Lit;
    use rstest::rstest;

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn random_aig(cis: usize, ands: usize, seed: u64) -> Aig {
        let mut rng = seed;
        let mut aig = Aig::new();
        let mut lits: Vec<Lit> = (0..cis).map(|_| aig.add_ci()).collect();
        while aig.num_ands() < ands {
            let pick = |rng: &mut u64| {
                let r = xorshift(rng);
                let recent = lits.len().min(12);
                let lit = lits[lits.len() - 1 - (r as usize >> 1) % recent];
                lit.not_cond(r & 1 == 1)
            };
            let (a, b) = (pick(&mut rng), pick(&mut rng));
            if a.var() != b.var() {
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                lits.push(aig.add_and(lo, hi));
            }
        }
        aig.add_co(*lits.last().expect("the AIG has ANDs"));
        aig
    }

    fn simulate(aig: &Aig, seed: u64) -> Vec<u64> {
        let mut rng = seed;
        let mut value = vec![0u64; aig.num_vars()];
        for &ci in aig.cis() {
            value[ci.index()] = xorshift(&mut rng);
        }
        for var in aig.and_vars() {
            let (f0, f1) = aig.fanins(var);
            let read =
                |lit: Lit| value[lit.var().index()] ^ if lit.is_complemented() { !0 } else { 0 };
            value[var.index()] = read(f0) & read(f1);
        }
        value
    }

    #[rstest]
    #[case(4, 4, 1)]
    #[case(5, 8, 2)]
    #[case(6, 16, 3)]
    #[case(6, 1, 4)]
    fn every_cut_computes_its_root(
        #[case] max_leaves: usize,
        #[case] cuts_per_node: usize,
        #[case] seed: u64,
    ) {
        let aig = random_aig(8, 120, seed);
        let pool = cut_pool(
            &aig,
            &CutPoolParams {
                max_leaves,
                cuts_per_node,
            },
        )
        .expect("valid params");
        let value = simulate(&aig, seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for var in aig.and_vars() {
            let cuts = pool.cuts(var);
            assert!(
                !cuts.is_empty() && cuts.len() <= cuts_per_node,
                "{var:?} has {} cuts",
                cuts.len()
            );
            for cut in cuts {
                assert!(
                    cut.leaves().len() <= max_leaves
                        && cut.leaves().windows(2).all(|w| w[0] < w[1])
                );
                for bit in 0..64 {
                    let minterm = cut.leaves().iter().enumerate().fold(0, |m, (i, leaf)| {
                        m | ((value[leaf.index()] >> bit & 1) as usize) << i
                    });
                    assert_eq!(
                        cut.truth() >> minterm & 1,
                        value[var.index()] >> bit & 1,
                        "cut {:?} of {var:?}",
                        cut.leaves()
                    );
                }
            }
        }
    }

    #[rstest]
    #[case(1, 4)]
    #[case(7, 4)]
    #[case(4, 0)]
    fn rejects_out_of_range_params(#[case] max_leaves: usize, #[case] cuts_per_node: usize) {
        let aig = random_aig(4, 10, 9);
        assert!(
            cut_pool(
                &aig,
                &CutPoolParams {
                    max_leaves,
                    cuts_per_node
                }
            )
            .is_err()
        );
    }
}
