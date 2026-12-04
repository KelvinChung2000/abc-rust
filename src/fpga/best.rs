//! Portfolio LUT synthesis. The Yosys abc9 recipe and every engine goal run on one swept AIG,
//! and the smallest result within a [`DelayBound`] under the caller's [`SynthTiming`] is kept.
//! [`DelayBound::Abc9Mfs`] is never slower or larger than abc9; [`DelayBound::LeastDelay`] is
//! never slower than any candidate. Balanced 0% also runs with `&mfs` growth 0, because growth
//! 2 trades the depth `&if` met for area.

use std::cmp::Ordering;
use std::thread::{self, ScopedJoinHandle};

use crate::aig::Aig;
use crate::design::Design;
use crate::io::LutLibrary;
use crate::map::{MapInput, MapLutParams, MappedNetwork, Network, map_network};
use crate::opt::dar::{Dc2Params, DchSnapshotParams, choice_miter, dc2, dch_snapshots};
use crate::opt::sfm::{MfsParams, mfs};
use crate::proof::dch::{DchParams, compute_choices};
use crate::sat::BatSat;
use crate::tim::TimingManager;

use super::{
    FpgaSynthError, FpgaSynthOutput, FpgaSynthParams, LutArch, SCORE_EPS, SynthGoal, SynthTiming,
    mfs_growth, output_of, rounds_on_swept, score_mapping, sweep_input, wires_output,
};

/// The flow that produced a [`Candidate`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Recipe {
    /// The swept AIG has no ANDs, so every CO is a CI or a constant.
    Wires,
    /// `&dc2; &dch -f -r; &if`, the Yosys abc9 script up to mapping.
    Abc9If,
    /// [`Recipe::Abc9If`] then `&mfs`. Its delay is the [`DelayBound::Abc9Mfs`] bound.
    Abc9Mfs,
    /// Round `round` of [`super::synthesize_rounds`] for `goal`, accepted or not, with `&mfs`
    /// allowed to add `mfs_growth` unit levels to the mapped depth.
    Engine {
        goal: SynthGoal,
        round: usize,
        mfs_growth: u32,
    },
}

/// The delay a candidate must meet to be kept by [`synthesize_best`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DelayBound {
    /// The delay of [`Recipe::Abc9Mfs`].
    Abc9Mfs,
    /// The least delay over all candidates.
    LeastDelay,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub recipe: Recipe,
    pub output: FpgaSynthOutput,
}

/// Every candidate in run order and the index of the one [`synthesize_best`] keeps.
#[derive(Clone, Debug)]
pub struct BestSynth {
    pub candidates: Vec<Candidate>,
    pub best: usize,
}

impl BestSynth {
    pub fn best(&self) -> &Candidate {
        &self.candidates[self.best]
    }
}

/// Synthesises `aig` for `arch` with the abc9 recipe and the engine's Delay, Balanced 0% (at
/// its own and at zero `&mfs` growth) and Area goals in parallel. Keeps the candidate of least
/// area, then LUTs, then edges, among those whose delay meets `bound`. Fails on the first
/// error of any recipe.
pub fn synthesize_best(
    aig: &Aig,
    arch: &LutArch,
    timing: &SynthTiming,
    bound: DelayBound,
) -> Result<BestSynth, FpgaSynthError> {
    let library = arch.build_library()?;
    let arrivals = timing.arrivals(aig.cis().len())?;
    let base = sweep_input(aig)?;
    if base.num_ands() == 0 {
        return Ok(BestSynth {
            candidates: vec![Candidate {
                recipe: Recipe::Wires,
                output: wires_output(base, &library, timing, &arrivals),
            }],
            best: 0,
        });
    }
    let k = library.max_lut_size();
    let goals = [
        FpgaSynthParams::delay(k),
        FpgaSynthParams::balanced(k, 0),
        FpgaSynthParams::balanced(k, 0),
        FpgaSynthParams::area(k),
    ]
    .map(|defaults| FpgaSynthParams {
        arch: arch.clone(),
        timing: timing.clone(),
        ..defaults
    });
    let growths = [
        mfs_growth(goals[0].goal),
        mfs_growth(goals[1].goal),
        0,
        mfs_growth(goals[3].goal),
    ];
    let (base, library, arrivals) = (&base, &library, arrivals.as_slice());
    let (abc9, engine) = thread::scope(|scope| {
        let abc9 = scope.spawn(|| abc9_recipe(base, library, timing, arrivals));
        let engine: Vec<_> = goals
            .iter()
            .zip(growths)
            .map(|(params, growth)| {
                scope.spawn(move || rounds_on_swept(base, library, params, arrivals, growth))
            })
            .collect();
        (join(abc9), engine.into_iter().map(join).collect::<Vec<_>>())
    });
    let mut candidates = Vec::from(abc9?);
    for ((params, mfs_growth), rounds) in goals.iter().zip(growths).zip(engine) {
        candidates.extend(rounds?.into_iter().enumerate().map(|(round, r)| Candidate {
            recipe: Recipe::Engine {
                goal: params.goal,
                round,
                mfs_growth,
            },
            output: r.output,
        }));
    }
    let reference = match bound {
        DelayBound::Abc9Mfs => {
            candidates
                .iter()
                .find(|c| c.recipe == Recipe::Abc9Mfs)
                .expect("the abc9 recipe yields an &mfs candidate")
                .output
                .delay
        }
        DelayBound::LeastDelay => candidates
            .iter()
            .map(|c| c.output.delay)
            .min_by(f32::total_cmp)
            .expect("the abc9 recipe yields candidates"),
    };
    let best = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.output.delay <= reference + SCORE_EPS)
        .min_by(|(_, a), (_, b)| smaller(&a.output, &b.output))
        .map(|(index, _)| index)
        .expect("the candidate that sets the bound meets it");
    Ok(BestSynth { candidates, best })
}

fn join<T>(handle: ScopedJoinHandle<'_, T>) -> T {
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn smaller(a: &FpgaSynthOutput, b: &FpgaSynthOutput) -> Ordering {
    let area = match (a.area - b.area).abs() <= SCORE_EPS {
        true => Ordering::Equal,
        false => a.area.total_cmp(&b.area),
    };
    area.then(a.luts.cmp(&b.luts))
        .then(a.edges.cmp(&b.edges))
        .then(a.delay.total_cmp(&b.delay))
}

/// `&dc2; &dch -f -r; &if; &mfs` on a box-free AIG, as `Session` runs the abc9 script.
fn abc9_recipe(
    base: &Aig,
    library: &LutLibrary,
    timing: &SynthTiming,
    arrivals: &[f32],
) -> Result<[Candidate; 2], FpgaSynthError> {
    let compressed = dc2(base, &Dc2Params::default())?;
    let snapshots = dch_snapshots(
        &compressed,
        &DchSnapshotParams {
            light_synthesis: true,
        },
    )?;
    let choices = compute_choices(
        &choice_miter(&snapshots),
        snapshots.len(),
        &DchParams::abc9_dch(),
        BatSat::default,
    )?;
    let timing_manager =
        TimingManager::without_boxes(arrivals.len(), choices.aig().cos().len(), arrivals);
    let input = MapInput {
        network: Network::Choices(&choices),
        timing: &timing_manager,
    };
    let params = MapLutParams {
        wire_delay: timing.wire_delay,
        ..MapLutParams::default()
    };
    let MappedNetwork::Rebuilt { aig, mapping } = map_network(&input, library, &params)?.mapped
    else {
        unreachable!("choice network always rebuilds");
    };
    let design = Design::new(aig.clone(), None, None, None, None)?;
    let refined = mfs(&design, &mapping, &MfsParams::default(), BatSat::default)?;
    let candidate = |recipe, aig: Aig, mapping| {
        let score = score_mapping(&aig, &mapping, library, timing, arrivals);
        Candidate {
            recipe,
            output: output_of(aig, mapping, score),
        }
    };
    Ok([
        candidate(Recipe::Abc9If, aig, mapping),
        candidate(
            Recipe::Abc9Mfs,
            refined.design.aig().clone(),
            refined.mapping,
        ),
    ])
}
