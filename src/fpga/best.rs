//! Portfolio LUT synthesis. The Yosys abc9 recipe and every engine goal run on one swept AIG,
//! and the smallest result whose delay does not exceed the abc9 recipe's is kept, so the
//! choice is never slower or larger than abc9 under the caller's [`SynthTiming`].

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
    output_of, rounds_on_swept, score_mapping, sweep_input, wires_output,
};

/// The flow that produced a [`Candidate`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Recipe {
    /// The swept AIG has no ANDs, so every CO is a CI or a constant.
    Wires,
    /// `&dc2; &dch -f -r; &if`, the Yosys abc9 script up to mapping.
    Abc9If,
    /// [`Recipe::Abc9If`] then `&mfs`. Its delay bounds every candidate [`synthesize_best`] keeps.
    Abc9Mfs,
    /// Round `round` of [`super::synthesize_rounds`] for `goal`, accepted or not.
    Engine { goal: SynthGoal, round: usize },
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

/// Synthesises `aig` for `arch` with the abc9 recipe and the engine's Delay, Balanced 0% and
/// Area goals in parallel. Keeps the candidate of least area, then LUTs, then edges, among
/// those no slower than [`Recipe::Abc9Mfs`]. Fails on the first error of any recipe.
pub fn synthesize_best(
    aig: &Aig,
    arch: &LutArch,
    timing: &SynthTiming,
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
        FpgaSynthParams::area(k),
    ]
    .map(|defaults| FpgaSynthParams {
        arch: arch.clone(),
        timing: timing.clone(),
        ..defaults
    });
    let (abc9, engine) = thread::scope(|scope| {
        let abc9 = scope.spawn(|| abc9_recipe(&base, &library, timing, &arrivals));
        let engine: Vec<_> = goals
            .iter()
            .map(|params| scope.spawn(|| rounds_on_swept(&base, &library, params, &arrivals)))
            .collect();
        (join(abc9), engine.into_iter().map(join).collect::<Vec<_>>())
    });
    let mut candidates = Vec::from(abc9?);
    for (params, rounds) in goals.iter().zip(engine) {
        candidates.extend(rounds?.into_iter().enumerate().map(|(round, r)| Candidate {
            recipe: Recipe::Engine {
                goal: params.goal,
                round,
            },
            output: r.output,
        }));
    }
    let reference = candidates
        .iter()
        .find(|c| c.recipe == Recipe::Abc9Mfs)
        .expect("the abc9 recipe yields an &mfs candidate")
        .output
        .delay;
    let best = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.output.delay <= reference + SCORE_EPS)
        .min_by(|(_, a), (_, b)| smaller(&a.output, &b.output))
        .map(|(index, _)| index)
        .expect("the abc9 &mfs candidate meets its own delay");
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
