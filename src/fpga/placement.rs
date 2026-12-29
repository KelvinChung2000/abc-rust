//! Wire delays for synthesis from the placement of a design.
//!
//! Synthesis restructures the AIG, so only the CIs, the COs and the functions of placed LUTs keep
//! a known position. Every other node gets one from a quadratic placement between them.

use rustc_hash::FxHashMap;

use crate::aig::choice::ChoiceAig;
use crate::aig::random::Random;
use crate::aig::{Aig, Lit, Var};
use crate::map::{DistanceTable, LutMapping, NodeWires, Position};

/// Delay of the wires between LUTs, CIs and COs, on top of the LUT library's pin delays.
#[derive(Clone, PartialEq, Debug)]
pub enum WireDelay {
    /// The same delay on every LUT input and none on COs, as `&if -W` does.
    Uniform(f32),
    /// Delay by distance, on every LUT input and CO.
    Placed(PlacedWires),
}

impl Default for WireDelay {
    fn default() -> WireDelay {
        WireDelay::Uniform(0.0)
    }
}

/// Where a design is placed, and the delay of a wire by distance.
#[derive(Clone, PartialEq, Debug)]
pub struct PlacedWires {
    /// One position per CI, in CI order.
    pub cis: Vec<Position>,
    /// One position per CO, in CO order.
    pub cos: Vec<Position>,
    /// Placed LUTs, as ANDs of the AIG given to synthesis. A node keeps the position of the
    /// first one that agrees with it on 1024 random input patterns, up to complement. An anchor
    /// that is constant on all of them is not used. The other nodes move freely.
    pub anchors: Vec<(Var, Position)>,
    pub delay: DistanceTable,
}

#[derive(thiserror::Error, Clone, PartialEq, Debug)]
pub enum PlacementError {
    #[error("{positions} CI positions for an AIG with {cis} CIs; give one position per CI")]
    CiCount { positions: usize, cis: usize },
    #[error("{positions} CO positions for an AIG with {cos} COs; give one position per CO")]
    CoCount { positions: usize, cos: usize },
    #[error("anchor {var:?} is not an AND of the AIG; anchor the root of a placed LUT")]
    Anchor { var: Var },
    #[error("position ({x}, {y}) is not finite")]
    NotFinite { x: f32, y: f32 },
    #[error(
        "the placement spans {span_x} by {span_y} but the distance table ends at {reach_x} by {reach_y}; extend the table"
    )]
    Reach {
        span_x: f32,
        span_y: f32,
        reach_x: usize,
        reach_y: usize,
    },
}

/// The values of a node under [`PATTERNS`] words of random inputs, complemented to start with 0.
type Signature = [u64; PATTERNS];

const PATTERNS: usize = 16;

/// [`PlacedWires`] checked against its AIG, with the anchors found by function.
pub(super) struct Placement {
    cis: Vec<Position>,
    cos: Vec<Position>,
    anchors: FxHashMap<Signature, Position>,
    delay: DistanceTable,
}

impl Placement {
    pub(super) fn new(aig: &Aig, wires: &PlacedWires) -> Result<Placement, PlacementError> {
        let (cis, cos) = (aig.cis().len(), aig.cos().len());
        if wires.cis.len() != cis {
            let positions = wires.cis.len();
            return Err(PlacementError::CiCount { positions, cis });
        }
        if wires.cos.len() != cos {
            let positions = wires.cos.len();
            return Err(PlacementError::CoCount { positions, cos });
        }
        let is_and = |var: Var| var.index() < aig.num_vars() && aig.is_and(var);
        if let Some(&(var, _)) = wires.anchors.iter().find(|(var, _)| !is_and(*var)) {
            return Err(PlacementError::Anchor { var });
        }
        let anchored = wires.anchors.iter().map(|(_, at)| at);
        check_reach(
            wires.cis.iter().chain(&wires.cos).chain(anchored),
            &wires.delay,
        )?;
        let mut anchors = FxHashMap::default();
        if !wires.anchors.is_empty() {
            let signatures = signatures(aig);
            for &(var, at) in &wires.anchors {
                anchors.entry(signatures[var.index()]).or_insert(at);
            }
            anchors.remove(&[0; PATTERNS]);
        }
        Ok(Placement {
            cis: wires.cis.clone(),
            cos: wires.cos.clone(),
            anchors,
            delay: wires.delay.clone(),
        })
    }

    /// Wires between the ANDs of `choices`. A choice class is one node with the fanins of all
    /// its members.
    pub(super) fn of_choices(&self, choices: &ChoiceAig) -> NodeWires<'_> {
        let aig = choices.aig();
        let mut head: Vec<usize> = (0..aig.num_vars()).collect();
        for var in (0..aig.num_vars()).rev() {
            if let Some(member) = choices.next(Var::from_index(var)) {
                head[member.index()] = head[var];
            }
        }
        let fanins = aig.and_vars().flat_map(|var| {
            let (a, b) = aig.fanins(var);
            [(a.var(), var), (b.var(), var)]
        });
        let wires = fanins.map(|(from, to)| (head[from.index()], head[to.index()]));
        let mut placed = self.place(aig, wires.collect());
        for var in 0..aig.num_vars() {
            placed.vars[var] = placed.vars[head[var]];
        }
        placed
    }

    /// Wires between the LUTs of `mapping`.
    pub(super) fn of_mapping(&self, aig: &Aig, mapping: &LutMapping) -> NodeWires<'_> {
        let luts = mapping.luts.iter();
        let wires = luts.flat_map(|lut| {
            let root = lut.root.index();
            lut.leaves.iter().map(move |leaf| (leaf.index(), root))
        });
        self.place(aig, wires.collect())
    }

    /// Places the vars that `wires` or a CO reaches. Nodes past the vars stand for the COs.
    fn place(&self, aig: &Aig, mut wires: Vec<(usize, usize)>) -> NodeWires<'_> {
        let vars = aig.num_vars();
        let drivers = aig.cos().iter().map(|lit| lit.var().index());
        wires.extend(drivers.enumerate().map(|(co, var)| (var, vars + co)));
        wires.retain(|&(from, to)| from != Var::CONST.index() && from != to);

        let mut fixed = vec![None; vars];
        fixed.extend(self.cos.iter().copied().map(Some));
        if !self.anchors.is_empty() {
            let signatures = signatures(aig);
            for var in aig.and_vars() {
                fixed[var.index()] = self.anchors.get(&signatures[var.index()]).copied();
            }
        }
        for (ci, &at) in aig.cis().iter().zip(&self.cis) {
            fixed[ci.index()] = Some(at);
        }
        let mut positions = quadratic_placement(&fixed, &wires);
        positions.truncate(vars);
        NodeWires {
            vars: positions,
            cos: self.cos.clone(),
            delay: &self.delay,
        }
    }
}

fn check_reach<'a>(
    positions: impl Iterator<Item = &'a Position>,
    delay: &DistanceTable,
) -> Result<(), PlacementError> {
    let (mut low, mut high) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for &Position { x, y } in positions {
        if !x.is_finite() || !y.is_finite() {
            return Err(PlacementError::NotFinite { x, y });
        }
        for (axis, value) in [x, y].into_iter().enumerate() {
            low[axis] = low[axis].min(value);
            high[axis] = high[axis].max(value);
        }
    }
    let (reach_x, reach_y) = delay.reach();
    let (span_x, span_y) = (high[0] - low[0], high[1] - low[1]);
    if span_x > reach_x as f32 || span_y > reach_y as f32 {
        return Err(PlacementError::Reach {
            span_x,
            span_y,
            reach_x,
            reach_y,
        });
    }
    Ok(())
}

fn signatures(aig: &Aig) -> Vec<Signature> {
    let mut random = Random::reset();
    let mut word = || u64::from(random.next_u32()) << 32 | u64::from(random.next_u32());
    let mut values = vec![[0; PATTERNS]; aig.num_vars()];
    for ci in aig.cis() {
        values[ci.index()] = std::array::from_fn(|_| word());
    }
    for var in aig.and_vars() {
        let (a, b) = aig.fanins(var);
        let value = |lit: Lit, i: usize| {
            values[lit.var().index()][i] ^ if lit.is_complemented() { u64::MAX } else { 0 }
        };
        values[var.index()] = std::array::from_fn(|i| value(a, i) & value(b, i));
    }
    for signature in values.iter_mut().filter(|s| s[0] & 1 == 1) {
        *signature = signature.map(|word| !word);
    }
    values
}

/// Least sum of squared wire lengths with the `fixed` nodes in place, by conjugate gradients.
/// The solution lies within the bounds of the fixed nodes, so rounding is cut off there.
/// A free node without wires gets no position. Every other free node must reach a fixed one.
fn quadratic_placement(
    fixed: &[Option<Position>],
    wires: &[(usize, usize)],
) -> Vec<Option<Position>> {
    const TOLERANCE: f64 = 1e-10;
    let mut degree = vec![0.0; fixed.len()];
    for &(a, b) in wires {
        degree[a] += 1.0;
        degree[b] += 1.0;
    }
    let free: Vec<usize> = (0..fixed.len())
        .filter(|&n| fixed[n].is_none() && degree[n] > 0.0)
        .collect();
    let dot = |a: &[f64], b: &[f64]| -> f64 { free.iter().map(|&n| a[n] * b[n]).sum() };
    let solve = |coordinate: fn(Position) -> f32| -> Vec<f64> {
        let mut at: Vec<f64> = fixed
            .iter()
            .map(|p| p.map_or(0.0, |p| f64::from(coordinate(p))))
            .collect();
        let pull = |at: &[f64]| {
            let mut pull = vec![0.0; at.len()];
            for &(a, b) in wires {
                pull[a] += at[b] - at[a];
                pull[b] += at[a] - at[b];
            }
            pull
        };
        let precondition = |residual: &[f64]| {
            let mut scaled = vec![0.0; residual.len()];
            free.iter()
                .for_each(|&n| scaled[n] = residual[n] / degree[n]);
            scaled
        };
        let mut residual = pull(&at);
        let mut direction = precondition(&residual);
        let mut energy = dot(&residual, &direction);
        let target = energy * TOLERANCE;
        let mut steps = 0;
        while energy > target {
            assert!(
                steps < 10 * free.len() + 100,
                "the quadratic placement does not converge; a free node reaches no fixed one"
            );
            let change = pull(&direction);
            let step = -energy / dot(&direction, &change);
            for &n in &free {
                at[n] += step * direction[n];
                residual[n] += step * change[n];
            }
            let scaled = precondition(&residual);
            let next = dot(&residual, &scaled);
            for &n in &free {
                direction[n] = scaled[n] + next / energy * direction[n];
            }
            energy = next;
            steps += 1;
        }
        at
    };
    let within_fixed = |coordinate: fn(Position) -> f32| -> Vec<f32> {
        let bounds = fixed.iter().flatten().map(|&p| coordinate(p));
        let low = bounds.clone().fold(f32::INFINITY, f32::min);
        let high = bounds.fold(f32::NEG_INFINITY, f32::max);
        let solved = solve(coordinate).into_iter();
        solved.map(|c| (c as f32).max(low).min(high)).collect()
    };
    let (x, y) = (within_fixed(|p| p.x), within_fixed(|p| p.y));
    let mut positions = fixed.to_vec();
    for &n in &free {
        positions[n] = Some(Position { x: x[n], y: y[n] });
    }
    positions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::Lut;

    fn at(x: f32) -> Position {
        Position { x, y: 2.0 * x }
    }

    #[test]
    fn free_nodes_settle_between_their_neighbours() {
        let fixed = [Some(at(0.0)), None, None, Some(at(9.0)), None];
        let placed = quadratic_placement(&fixed, &[(0, 1), (1, 2), (2, 3)]);
        for (node, expected) in [(0, 0.0), (1, 3.0), (2, 6.0), (3, 9.0)] {
            let Position { x, y } = placed[node].unwrap();
            let error = (x - expected).abs().max((y - 2.0 * expected).abs());
            assert!(error < 1e-3, "node {node} at ({x}, {y})");
        }
        assert_eq!(placed[4], None);
    }

    #[test]
    fn free_nodes_stay_within_the_fixed_ones() {
        let ends = [(24.1, 24.1), (0.3, 24.1), (0.3, 0.3)];
        let mut fixed = Vec::new();
        let mut wires = Vec::new();
        for (length, (from, to)) in (5..60).zip(ends.into_iter().cycle()) {
            let first = fixed.len();
            fixed.resize(first + length, None);
            fixed[first] = Some(at(from));
            fixed[first + length - 1] = Some(at(to));
            wires.extend((first + 1..first + length).map(|n| (n - 1, n)));
        }
        for placed in quadratic_placement(&fixed, &wires).into_iter().flatten() {
            assert!((0.3..=24.1).contains(&placed.x), "x is {}", placed.x);
        }
    }

    #[test]
    fn an_anchor_holds_its_function_in_a_restructured_aig() {
        let three_input_and = |swap: bool| {
            let mut aig = Aig::new();
            let mut pins = [aig.add_ci(), aig.add_ci(), aig.add_ci()];
            if swap {
                pins.reverse();
            }
            let inner = aig.add_and(pins[0], pins[1]);
            let root = aig.add_and(inner, pins[2]);
            aig.add_co(!root);
            (aig, inner.var(), root.var())
        };
        let (aig, _, root) = three_input_and(false);
        let placement = Placement::new(
            &aig,
            &PlacedWires {
                cis: vec![at(0.0); 3],
                cos: vec![at(0.0)],
                anchors: vec![(root, at(4.0))],
                delay: DistanceTable::new(vec![vec![0.0; 9]; 5]).unwrap(),
            },
        )
        .unwrap();
        let (other, inner, root) = three_input_and(true);
        let lut = |root, leaves| Lut { root, leaves };
        let cis: Vec<Var> = other.cis().to_vec();
        let mapping = LutMapping {
            luts: vec![
                lut(inner, vec![cis[2], cis[1]]),
                lut(root, vec![inner, cis[0]]),
            ],
        };
        let wires = placement.of_mapping(&other, &mapping);
        assert_eq!(wires.vars[root.index()], Some(at(4.0)));
        assert!((wires.vars[inner.index()].unwrap().x - 4.0 / 3.0).abs() < 1e-3);
    }
}
