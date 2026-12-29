//! A LUT cover of an AIG, its validation and its statistics.

use rustc_hash::FxHashSet;
use thiserror::Error;

use crate::aig::{Aig, Node, Var};
use crate::io::LutLibrary;
use crate::map::mapper::{FLOAT_LARGE, LutCosts};
use crate::map::wires::NodeWires;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Lut {
    pub root: Var,
    pub leaves: Vec<Var>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct LutMapping {
    pub luts: Vec<Lut>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MappingStats {
    pub lut_count: usize,
    pub edge_count: usize,
    /// Longest chain of LUTs from a CI to a CO (ABC's `lev`).
    pub levels: u32,
    /// `size_histogram[n]` counts LUTs with `n` leaves.
    pub size_histogram: Vec<usize>,
}

#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum MappingError {
    #[error("LUT root {root:?} is not an AND node; only AND vars can be LUT outputs")]
    RootNotAnd { root: Var },
    #[error("LUT root {root:?} appears more than once; each AND var carries at most one LUT")]
    DuplicateRoot { root: Var },
    #[error("LUT at {root:?} has {leaves} leaves but the LUT library allows at most {max}")]
    TooManyLeaves {
        root: Var,
        leaves: usize,
        max: usize,
    },
    #[error(
        "leaf {leaf:?} of the LUT at {root:?} is neither a CI nor the root of another LUT, so nothing drives it"
    )]
    LeafNotDriven { root: Var, leaf: Var },
    #[error(
        "leaf {leaf:?} of the LUT at {root:?} is numbered after its root, which would form a combinational loop"
    )]
    LeafAfterRoot { root: Var, leaf: Var },
    #[error(
        "leaves of the LUT at {root:?} do not form a cut: CI {escaped_to:?} is reachable from the root without passing a leaf"
    )]
    NotACut { root: Var, escaped_to: Var },
    #[error("CO {co} is driven by AND {driver:?}, which is not the root of any LUT")]
    CoNotDriven { co: usize, driver: Var },
}

impl LutMapping {
    pub fn validate(&self, aig: &Aig, max_lut_size: usize) -> Result<(), MappingError> {
        for lut in &self.luts {
            if lut.root.index() >= aig.num_vars() || !aig.is_and(lut.root) {
                return Err(MappingError::RootNotAnd { root: lut.root });
            }
        }
        let mut roots = FxHashSet::default();
        for lut in &self.luts {
            if !roots.insert(lut.root) {
                return Err(MappingError::DuplicateRoot { root: lut.root });
            }
        }
        for lut in &self.luts {
            if lut.leaves.len() > max_lut_size {
                return Err(MappingError::TooManyLeaves {
                    root: lut.root,
                    leaves: lut.leaves.len(),
                    max: max_lut_size,
                });
            }
        }
        for lut in &self.luts {
            for &leaf in &lut.leaves {
                let driven = leaf.index() < aig.num_vars()
                    && (aig.is_ci(leaf) || (leaf != lut.root && roots.contains(&leaf)));
                if !driven {
                    return Err(MappingError::LeafNotDriven {
                        root: lut.root,
                        leaf,
                    });
                }
                if leaf > lut.root {
                    return Err(MappingError::LeafAfterRoot {
                        root: lut.root,
                        leaf,
                    });
                }
            }
        }
        let mut stamp = vec![usize::MAX; aig.num_vars()];
        let mut stack = Vec::new();
        for (i, lut) in self.luts.iter().enumerate() {
            for &leaf in &lut.leaves {
                stamp[leaf.index()] = i;
            }
            stamp[Var::CONST.index()] = i;
            stack.clear();
            stack.push(lut.root);
            while let Some(var) = stack.pop() {
                match aig.node(var) {
                    Node::Const => {}
                    Node::Ci { .. } => {
                        return Err(MappingError::NotACut {
                            root: lut.root,
                            escaped_to: var,
                        });
                    }
                    Node::And { fanin0, fanin1 } => {
                        for fanin in [fanin0.var(), fanin1.var()] {
                            if stamp[fanin.index()] != i {
                                stamp[fanin.index()] = i;
                                stack.push(fanin);
                            }
                        }
                    }
                }
            }
        }
        for (co, driver) in aig.cos().iter().enumerate() {
            let driver = driver.var();
            if aig.is_and(driver) && !roots.contains(&driver) {
                return Err(MappingError::CoNotDriven { co, driver });
            }
        }
        Ok(())
    }

    /// Statistics of a mapping that passed [`LutMapping::validate`].
    pub fn stats(&self, aig: &Aig) -> MappingStats {
        let mut size_histogram = vec![0usize; self.max_leaves() + 1];
        let mut edge_count = 0;
        for lut in &self.luts {
            size_histogram[lut.leaves.len()] += 1;
            edge_count += lut.leaves.len();
        }
        // Leaves precede their root in var order, so ascending roots is a topological order.
        let mut order: Vec<&Lut> = self.luts.iter().collect();
        order.sort_by_key(|lut| lut.root);
        let mut level = vec![0u32; aig.num_vars()];
        for lut in order {
            let deepest = lut
                .leaves
                .iter()
                .map(|leaf| level[leaf.index()])
                .max()
                .unwrap_or(0);
            level[lut.root.index()] = deepest + 1;
        }
        let levels = aig
            .cos()
            .iter()
            .map(|co| level[co.var().index()])
            .max()
            .unwrap_or(0);
        MappingStats {
            lut_count: self.luts.len(),
            edge_count,
            levels,
            size_histogram,
        }
    }

    /// Area under `library`. With a pair rule, both LUTs of each of [`LutMapping::pairs`] cost
    /// `paired_area` and every other LUT costs its library area.
    pub fn area(&self, library: &LutLibrary) -> f32 {
        let area_of = |lut: &Lut| {
            let size = lut.leaves.len().clamp(1, library.max_lut_size());
            library.entry(size).area
        };
        let unpaired: f32 = self.luts.iter().map(area_of).sum();
        let Some(rule) = library.pairing() else {
            return unpaired;
        };
        let saved: f32 = self
            .pairs(rule)
            .into_iter()
            .map(|(a, b)| area_of(&self.luts[a]) + area_of(&self.luts[b]) - 2.0 * rule.paired_area)
            .sum();
        unpaired - saved
    }

    /// Latest CO arrival of a mapping that passed [`LutMapping::validate`], with CI `i` arriving
    /// at `ci_arrivals[i]` and each LUT delayed as `If_CutDelay` does under `library` plus
    /// `wire_delay` and `wires`. Equals the mapper's final delay for the same `aig` and `wires`.
    /// Panics unless there is one arrival per CI.
    pub fn delay(
        &self,
        aig: &Aig,
        library: &LutLibrary,
        wire_delay: f32,
        wires: Option<&NodeWires<'_>>,
        ci_arrivals: &[f32],
    ) -> f32 {
        assert_eq!(ci_arrivals.len(), aig.cis().len(), "one arrival per CI");
        let costs = LutCosts::new(library, wire_delay);
        let mut arrival = vec![-FLOAT_LARGE; aig.num_vars()];
        for (&ci, &at) in aig.cis().iter().zip(ci_arrivals) {
            arrival[ci.index()] = at;
        }
        let mut order: Vec<&Lut> = self.luts.iter().collect();
        order.sort_by_key(|lut| lut.root);
        for lut in order {
            let mut leaves: Vec<f32> = lut
                .leaves
                .iter()
                .map(|&l| arrival[l.index()] + wires.map_or(0.0, |w| w.between(l, lut.root)))
                .collect();
            let pins = costs.delay_of(leaves.len());
            let latest = if costs.per_pin() {
                leaves.sort_by(|a, b| b.total_cmp(a));
                leaves
                    .iter()
                    .zip(pins)
                    .map(|(at, pin)| at + pin)
                    .fold(-FLOAT_LARGE, f32::max)
            } else {
                leaves
                    .iter()
                    .map(|at| at + pins[0])
                    .fold(-FLOAT_LARGE, f32::max)
            };
            arrival[lut.root.index()] = latest;
        }
        aig.cos()
            .iter()
            .enumerate()
            .map(|(co, lit)| {
                arrival[lit.var().index()] + wires.map_or(0.0, |w| w.to_co(lit.var(), co))
            })
            .fold(-FLOAT_LARGE, f32::max)
    }

    pub fn max_leaves(&self) -> usize {
        self.luts
            .iter()
            .map(|lut| lut.leaves.len())
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aig::Lit;
    use crate::io::PairRule;
    use rstest::rstest;

    /// Vars 1, 2 and 3 are CIs, var 4 is `1 & 2`, var 5 is `4 & 3`, the single CO is var 5.
    fn two_level_aig() -> Aig {
        let mut aig = Aig::new();
        let a = aig.add_ci();
        let b = aig.add_ci();
        let c = aig.add_ci();
        let n = aig.add_and(a, b);
        let m = aig.add_and(n, c);
        aig.add_co(m);
        aig
    }

    fn mapping(luts: Vec<(usize, Vec<usize>)>) -> LutMapping {
        LutMapping {
            luts: luts
                .into_iter()
                .map(|(root, leaves)| Lut {
                    root: Var::from_index(root),
                    leaves: leaves.into_iter().map(Var::from_index).collect(),
                })
                .collect(),
        }
    }

    #[rstest]
    #[case::single_lut(vec![(5, vec![1, 2, 3])], 3, Ok(()))]
    #[case::two_luts(vec![(4, vec![1, 2]), (5, vec![4, 3])], 3, Ok(()))]
    #[case::co_not_driven(vec![(4, vec![1, 2])], 3, Err(MappingError::CoNotDriven { co: 0, driver: Var::from_index(5) }))]
    #[case::leaf_not_driven(vec![(5, vec![4, 3])], 3, Err(MappingError::LeafNotDriven { root: Var::from_index(5), leaf: Var::from_index(4) }))]
    #[case::not_a_cut(vec![(5, vec![1, 3])], 3, Err(MappingError::NotACut { root: Var::from_index(5), escaped_to: Var::from_index(2) }))]
    #[case::too_many(vec![(5, vec![1, 2, 3])], 2, Err(MappingError::TooManyLeaves { root: Var::from_index(5), leaves: 3, max: 2 }))]
    #[case::duplicate(vec![(5, vec![1, 2, 3]), (5, vec![4, 3])], 3, Err(MappingError::DuplicateRoot { root: Var::from_index(5) }))]
    #[case::root_not_and(vec![(5, vec![1, 2, 3]), (3, vec![1])], 3, Err(MappingError::RootNotAnd { root: Var::from_index(3) }))]
    #[case::const_leaf(vec![(5, vec![0, 1, 2, 3])], 4, Err(MappingError::LeafNotDriven { root: Var::from_index(5), leaf: Var::from_index(0) }))]
    #[case::leaf_after_root(vec![(4, vec![1, 2, 5]), (5, vec![4, 3])], 3, Err(MappingError::LeafAfterRoot { root: Var::from_index(4), leaf: Var::from_index(5) }))]
    fn validate_cases(
        #[case] luts: Vec<(usize, Vec<usize>)>,
        #[case] max_lut_size: usize,
        #[case] expected: Result<(), MappingError>,
    ) {
        let aig = two_level_aig();
        assert_eq!(mapping(luts).validate(&aig, max_lut_size), expected);
    }

    #[rstest]
    #[case::lone_lut(vec![vec![1, 2]], 1.0)]
    #[case::disjoint_leaves_fit(vec![vec![1, 2], vec![3, 4, 5]], 1.0)]
    #[case::disjoint_leaves_overflow(vec![vec![1, 2, 3], vec![4, 5, 6]], 2.0)]
    #[case::shared_leaf_makes_it_fit(vec![vec![1, 2, 3], vec![3, 4, 5]], 1.0)]
    #[case::six_inputs_never_pair(vec![vec![1, 2], vec![1, 2, 3, 4, 5, 6]], 2.0)]
    #[case::one_partner_each(vec![vec![1, 2], vec![1, 3], vec![2, 3]], 2.0)]
    #[case::small_luts_kept_for_three_input_luts(
        vec![vec![1, 2], vec![1, 3], vec![4, 5, 6], vec![7, 8, 9]], 2.0)]
    #[case::subset_of_five(vec![vec![1, 2, 3, 4, 5], vec![2, 3, 4, 5], vec![6, 7, 8, 9]], 2.0)]
    fn dual_output_area_gives_each_lut_one_partner(
        #[case] leaves: Vec<Vec<usize>>,
        #[case] cells: f32,
    ) {
        let rule = PairRule {
            max_leaves: 5,
            max_union: 5,
            paired_area: 0.5,
        };
        let luts = leaves
            .into_iter()
            .enumerate()
            .map(|(i, leaves)| (100 + i, leaves))
            .collect();
        let library = LutLibrary::dual_output(6, rule).unwrap();
        assert_eq!(mapping(luts).area(&library), cells);
    }

    #[test]
    fn stats_count_levels_and_edges() {
        let aig = two_level_aig();
        let mapping = mapping(vec![(4, vec![1, 2]), (5, vec![4, 3])]);
        let stats = mapping.stats(&aig);
        assert_eq!(stats.lut_count, 2);
        assert_eq!(stats.edge_count, 4);
        assert_eq!(stats.levels, 2);
        assert_eq!(stats.size_histogram[2], 2);
    }

    #[test]
    fn constant_is_a_terminal_of_the_cut_search() {
        let mut aig = Aig::new();
        let a = aig.add_ci();
        let n = aig.add_and(a, Lit::TRUE);
        aig.add_co(n);
        let mapping = mapping(vec![(2, vec![1])]);
        assert_eq!(mapping.validate(&aig, 1), Ok(()));
    }
}
