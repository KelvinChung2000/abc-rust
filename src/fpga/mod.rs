//! High-level FPGA LUT logic synthesis and technology mapping engine.
//!
//! Combines multi-snapshot DAG-aware AIG optimization (`sweep`, `dc2`, `rewrite`,
//! `refactor`, `balance`, `resub`), SAT-swept structural choices (`dch`), priority-cut
//! LUT mapping (`if`) for arbitrary standard or fracturable LUT architectures,
//! SAT don't-care LUT resubstitution (`mfs` with multi-divisor elimination), and
//! post-mapping LUT cone repacking (`lutpack` with exact Ashenhurst-Curtis decomposition).

use crate::aig::Aig;
use crate::aig::choice::ChoiceAig;
use crate::aig::strash::strash_and_cleanup;
use crate::design::Design;
use crate::io::{LibraryError, LutLibrary, PairRule};
use crate::map::{
    LutMapping, MapError, MapInput, MapLutParams, MappedNetwork, Network, map_network,
};
use crate::opt::dar::{
    DarError, Dc2Params, DchSnapshotParams, ResubParams, balance_aig, choice_miter, dc2,
    dch_snapshots, refactor_aig, resub_aig, rewrite_aig,
};
use crate::opt::lutpack::{LutpackParams, lutpack};
use crate::opt::sfm::{MfsError, MfsParams, mfs};
use crate::opt::sweep::{SweepError, sweep};
use crate::proof::dch::{DchError, DchParams, compute_choices};
use crate::sat::BatSat;
use crate::tim::TimingManager;

mod best;
mod placement;

pub use best::{BestSynth, Candidate, DelayBound, Recipe, synthesize_best};
use placement::Placement;
pub use placement::{PlacedWires, PlacementError, WireDelay};

/// Optimization objective for FPGA LUT synthesis.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SynthGoal {
    /// Minimize LUT count / total LUT area with unconstrained depth.
    Area,
    /// Minimize area while keeping logic depth within `delay_relax_pct`% of delay-optimal.
    Balanced { delay_relax_pct: u32 },
    /// Minimize logic depth first, then recover area without increasing depth (abc9-style).
    Delay,
}

/// Fracturable LUT specification (e.g., FLUT5: `sub_lut_size = 4`, Xilinx LUT6_2: `sub_lut_size = 5`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FracturableSpec {
    /// Maximum inputs of each fractured sub-LUT.
    pub sub_lut_size: usize,
    /// Relative area weight of a sub-LUT (`<= sub_lut_size` inputs) vs a full LUT (`1.0`).
    pub sub_lut_area: f32,
    /// Input pins two sub-LUTs share in one cell; when set, a sub-LUT costs `sub_lut_area`
    /// only while a sibling LUT fits those pins with it, and `1.0` otherwise.
    pub pair_inputs: Option<usize>,
}

/// Target FPGA LUT architecture.
#[derive(Clone, Debug)]
pub struct LutArch {
    /// Maximum inputs of a single LUT (e.g., 4, 5, 6).
    pub max_lut_size: usize,
    /// Optional fracturable sub-LUT model.
    pub fracturable: Option<FracturableSpec>,
    /// Optional custom LUT library overriding `max_lut_size` / `fracturable`.
    pub library: Option<LutLibrary>,
}

impl LutArch {
    /// Standard non-fracturable K-LUT architecture (unit area, unit delay for sizes `1..=k`).
    pub fn uniform(k: usize) -> LutArch {
        LutArch {
            max_lut_size: k,
            fracturable: None,
            library: None,
        }
    }

    /// Fracturable LUT architecture (e.g., FLUT5 = `(5, 4, 0.55)` or LUT6_2 = `(6, 5, 0.55)`).
    pub fn fracturable(max_lut_size: usize, sub_lut_size: usize, sub_lut_area: f32) -> LutArch {
        LutArch {
            max_lut_size,
            fracturable: Some(FracturableSpec {
                sub_lut_size,
                sub_lut_area,
                pair_inputs: None,
            }),
            library: None,
        }
    }

    /// Dual-output fracturable architecture (e.g., FLUT5 = `(4, 4, 0.5, 6)`: two LUT4s on 6 pins).
    pub fn dual_output(
        max_lut_size: usize,
        sub_lut_size: usize,
        sub_lut_area: f32,
        pair_inputs: usize,
    ) -> LutArch {
        LutArch {
            max_lut_size,
            fracturable: Some(FracturableSpec {
                sub_lut_size,
                sub_lut_area,
                pair_inputs: Some(pair_inputs),
            }),
            library: None,
        }
    }

    /// Builds the [`LutLibrary`] corresponding to this architecture.
    pub fn build_library(&self) -> Result<LutLibrary, LibraryError> {
        if let Some(lib) = &self.library {
            return Ok(lib.clone());
        }
        match self.fracturable {
            Some(FracturableSpec {
                sub_lut_size,
                sub_lut_area,
                pair_inputs: Some(max_union),
            }) => LutLibrary::dual_output(
                self.max_lut_size,
                PairRule {
                    max_leaves: sub_lut_size,
                    max_union,
                    paired_area: sub_lut_area,
                },
            ),
            Some(FracturableSpec {
                sub_lut_size,
                sub_lut_area,
                pair_inputs: None,
            }) => LutLibrary::fracturable(self.max_lut_size, sub_lut_size, sub_lut_area),
            None => LutLibrary::uniform(self.max_lut_size),
        }
    }
}

/// Arrival time of each CI of the AIG given to [`synthesize`].
#[derive(Clone, PartialEq, Debug, Default)]
pub enum CiArrivals {
    #[default]
    Zero,
    /// One arrival per CI, in CI order.
    PerCi(Vec<f32>),
}

/// The delay model the mapper optimises and [`FpgaSynthOutput::delay`] reports: the LUT
/// library's pin delays, plus the wires, from the CI arrivals.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct SynthTiming {
    pub ci_arrivals: CiArrivals,
    pub wires: WireDelay,
}

impl SynthTiming {
    fn resolve(&self, aig: &Aig) -> Result<Timing, FpgaSynthError> {
        let cis = aig.cis().len();
        let arrivals = match &self.ci_arrivals {
            CiArrivals::Zero => vec![0.0; cis],
            CiArrivals::PerCi(arrivals) if arrivals.len() == cis => arrivals.clone(),
            CiArrivals::PerCi(arrivals) => {
                return Err(FpgaSynthError::CiArrivals {
                    arrivals: arrivals.len(),
                    cis,
                });
            }
        };
        let (wire_delay, placement) = match &self.wires {
            WireDelay::Uniform(delay) => (*delay, None),
            WireDelay::Placed(wires) => (0.0, Some(Placement::new(aig, wires)?)),
        };
        Ok(Timing {
            arrivals,
            wire_delay,
            placement,
        })
    }
}

/// [`SynthTiming`] checked against the AIG given to synthesis.
struct Timing {
    arrivals: Vec<f32>,
    wire_delay: f32,
    placement: Option<Placement>,
}

impl Timing {
    fn map(
        &self,
        choices: &ChoiceAig,
        library: &LutLibrary,
        params: MapLutParams,
    ) -> Result<(Aig, LutMapping), MapError> {
        let cos = choices.aig().cos().len();
        let manager = TimingManager::without_boxes(self.arrivals.len(), cos, &self.arrivals);
        let wires = self.placement.as_ref().map(|p| p.of_choices(choices));
        let input = MapInput {
            network: Network::Choices(choices),
            timing: &manager,
            wires: wires.as_ref(),
        };
        let params = MapLutParams {
            wire_delay: self.wire_delay,
            ..params
        };
        let MappedNetwork::Rebuilt { aig, mapping } = map_network(&input, library, &params)?.mapped
        else {
            unreachable!("choice network always rebuilds");
        };
        Ok((aig, mapping))
    }

    fn delay(&self, aig: &Aig, mapping: &LutMapping, library: &LutLibrary) -> f32 {
        let wires = self.placement.as_ref().map(|p| p.of_mapping(aig, mapping));
        mapping.delay(
            aig,
            library,
            self.wire_delay,
            wires.as_ref(),
            &self.arrivals,
        )
    }
}

/// Parameters controlling [`synthesize`].
#[derive(Clone, Debug)]
pub struct FpgaSynthParams {
    pub arch: LutArch,
    pub goal: SynthGoal,
    pub timing: SynthTiming,
    /// Number of synthesis-mapping feedback rounds (`1` = single pass, `2` = feed back post-MFS AIG).
    pub rounds: usize,
    /// Priority cuts retained per AIG node during mapping.
    pub cuts_per_node: usize,
}

impl FpgaSynthParams {
    pub fn area(k: usize) -> FpgaSynthParams {
        FpgaSynthParams {
            arch: LutArch::uniform(k),
            goal: SynthGoal::Area,
            timing: SynthTiming::default(),
            rounds: 4,
            cuts_per_node: 16,
        }
    }

    pub fn balanced(k: usize, delay_relax_pct: u32) -> FpgaSynthParams {
        FpgaSynthParams {
            arch: LutArch::uniform(k),
            goal: SynthGoal::Balanced { delay_relax_pct },
            timing: SynthTiming::default(),
            rounds: 2,
            cuts_per_node: 16,
        }
    }

    pub fn delay(k: usize) -> FpgaSynthParams {
        FpgaSynthParams {
            arch: LutArch::uniform(k),
            goal: SynthGoal::Delay,
            timing: SynthTiming::default(),
            rounds: 1,
            cuts_per_node: 12,
        }
    }
}

/// Errors from [`synthesize`].
#[derive(Debug, thiserror::Error)]
pub enum FpgaSynthError {
    #[error("{arrivals} CI arrivals for an AIG with {cis} CIs; give one arrival per CI")]
    CiArrivals { arrivals: usize, cis: usize },
    #[error("placement error: {0}")]
    Placement(#[from] PlacementError),
    #[error("invalid LUT library: {0}")]
    Library(#[from] LibraryError),
    #[error("design error: {0}")]
    Design(#[from] crate::design::DesignError),
    #[error("sweep error: {0}")]
    Sweep(#[from] SweepError),
    #[error("dar optimization error: {0}")]
    Dar(#[from] DarError),
    #[error("choice computation error: {0}")]
    Dch(#[from] DchError),
    #[error("LUT mapping error: {0}")]
    Map(#[from] MapError),
    #[error("MFS optimization error: {0}")]
    Mfs(#[from] MfsError),
}

/// Result of [`synthesize`].
#[derive(Clone, Debug)]
pub struct FpgaSynthOutput {
    pub aig: Aig,
    pub mapping: LutMapping,
    pub luts: usize,
    pub edges: usize,
    /// Longest LUT chain in LUTs.
    pub depth: usize,
    /// Latest CO arrival under [`SynthTiming`]; `-1e20` (`-IF_FLOAT_LARGE`) when every CO is
    /// a constant.
    pub delay: f32,
    /// [`LutMapping::area`]: LUTs that share a dual-output cell cost `sub_lut_area` each.
    pub area: f32,
}

#[derive(Clone, Copy, Debug)]
struct Score {
    area: f32,
    luts: usize,
    edges: usize,
    depth: usize,
    delay: f32,
}

const SCORE_EPS: f32 = 1e-4;

fn score_mapping(aig: &Aig, mapping: &LutMapping, library: &LutLibrary, timing: &Timing) -> Score {
    let stats = mapping.stats(aig);
    Score {
        area: mapping.area(library),
        luts: stats.lut_count,
        edges: stats.edge_count,
        depth: stats.levels as usize,
        delay: timing.delay(aig, mapping, library),
    }
}

fn is_better(cand: Score, best: Score, goal: SynthGoal) -> bool {
    let area_order = || {
        cand.area < best.area - SCORE_EPS
            || ((cand.area - best.area).abs() <= SCORE_EPS
                && (cand.luts < best.luts || (cand.luts == best.luts && cand.edges < best.edges)))
    };
    let delay_ties = (cand.delay - best.delay).abs() <= SCORE_EPS;
    match goal {
        SynthGoal::Delay => cand.delay < best.delay - SCORE_EPS || (delay_ties && area_order()),
        SynthGoal::Area | SynthGoal::Balanced { .. } => {
            area_order()
                || ((cand.area - best.area).abs() <= SCORE_EPS
                    && cand.luts == best.luts
                    && cand.edges == best.edges
                    && cand.delay < best.delay - SCORE_EPS)
        }
    }
}

fn map_choices(
    snapshots: &[Aig],
    library: &LutLibrary,
    params: &FpgaSynthParams,
    timing: &Timing,
) -> Result<(Aig, LutMapping), FpgaSynthError> {
    let miter = choice_miter(snapshots);
    let choices = compute_choices(
        &miter,
        snapshots.len(),
        &DchParams::abc9_dch(),
        BatSat::default,
    )?;
    let map_params = match params.goal {
        SynthGoal::Area => MapLutParams {
            cuts_per_node: params.cuts_per_node,
            area_flow_iterations: 2,
            exact_area_iterations: 4,
            edge_recovery: true,
            preprocess: false,
            expand_reduce: true,
            area_only: true,
            ..MapLutParams::default()
        },
        SynthGoal::Balanced { delay_relax_pct } => MapLutParams {
            cuts_per_node: params.cuts_per_node,
            relax_ratio: delay_relax_pct,
            area_flow_iterations: 2,
            exact_area_iterations: 4,
            edge_recovery: true,
            preprocess: true,
            expand_reduce: true,
            area_only: false,
            ..MapLutParams::default()
        },
        SynthGoal::Delay => MapLutParams {
            cuts_per_node: params.cuts_per_node,
            area_flow_iterations: 1,
            exact_area_iterations: 3,
            edge_recovery: true,
            preprocess: true,
            expand_reduce: true,
            area_only: false,
            ..MapLutParams::default()
        },
    };
    Ok(timing.map(&choices, library, map_params)?)
}

fn post_optimize(
    aig: Aig,
    mapping: LutMapping,
    k: usize,
    goal: SynthGoal,
    mfs_growth: u32,
) -> Result<(Aig, LutMapping), FpgaSynthError> {
    let pack_params = LutpackParams {
        preserve_depth: matches!(goal, SynthGoal::Balanced { .. }),
        ..LutpackParams::new(k)
    };
    let (aig, mapping) = match goal {
        SynthGoal::Delay => (aig, mapping),
        SynthGoal::Area | SynthGoal::Balanced { .. } => lutpack(&aig, &mapping, &pack_params),
    };
    let mfs_params = MfsParams {
        growth_level: mfs_growth,
        max_lut_size: Some(k),
        ..MfsParams::default()
    };
    let design = Design::new(aig, None, None, None, None)?;
    let refined = mfs(&design, &mapping, &mfs_params, BatSat::default)?;
    let (aig, mapping) = (refined.design.aig().clone(), refined.mapping);
    let (aig, mapping) = match goal {
        SynthGoal::Delay => (aig, mapping),
        SynthGoal::Area | SynthGoal::Balanced { .. } => lutpack(&aig, &mapping, &pack_params),
    };
    Ok((aig, mapping))
}

/// Unit levels `&mfs` may add to the mapped depth after each round of `goal`.
fn mfs_growth(goal: SynthGoal) -> u32 {
    match goal {
        SynthGoal::Area => 100,
        SynthGoal::Balanced { .. } => 2,
        SynthGoal::Delay => 0,
    }
}

fn area_optimize_aig(aig: &Aig) -> Result<Vec<Aig>, DarError> {
    let dc2_area = Dc2Params {
        update_level: false,
        ci_levels: None,
    };
    let s0 = aig.clone();
    // Round 1: compress2(area) + resub -K 6 + rw + rf
    let cur = dc2(&s0, &dc2_area)?;
    let cur = resub_aig(
        &cur,
        &ResubParams {
            max_cut_size: 6,
            use_zeros: false,
            update_level: false,
            ..ResubParams::default()
        },
    )?;
    let cur = rewrite_aig(&cur, false, false)?;
    let s1 = refactor_aig(&cur, false, false)?;

    // Round 2: resub -K 8 + compress2(area) + resub -K 8 -z
    let cur = resub_aig(
        &s1,
        &ResubParams {
            max_cut_size: 8,
            use_zeros: false,
            update_level: false,
            ..ResubParams::default()
        },
    )?;
    let cur = dc2(&cur, &dc2_area)?;
    let s2 = resub_aig(
        &cur,
        &ResubParams {
            max_cut_size: 8,
            use_zeros: true,
            update_level: false,
            ..ResubParams::default()
        },
    )?;

    // Round 3: resub -K 10 + rwz + rfz + resub -K 10
    let cur = resub_aig(
        &s2,
        &ResubParams {
            max_cut_size: 10,
            use_zeros: false,
            update_level: false,
            ..ResubParams::default()
        },
    )?;
    let cur = rewrite_aig(&cur, false, true)?;
    let cur = refactor_aig(&cur, false, true)?;
    let s3 = resub_aig(
        &cur,
        &ResubParams {
            max_cut_size: 10,
            use_zeros: false,
            update_level: false,
            ..ResubParams::default()
        },
    )?;

    // Order matches ABC's convention: strongest optimized snapshot first, original last.
    Ok(vec![s3, s2, s1, s0])
}

/// Runs full FPGA LUT logic synthesis and technology mapping on a combinational `aig`.
pub fn synthesize(aig: &Aig, params: &FpgaSynthParams) -> Result<FpgaSynthOutput, FpgaSynthError> {
    let rounds = synthesize_rounds(aig, params)?;
    let best = rounds
        .into_iter()
        .rfind(|r| r.accepted)
        .expect("the first round is always accepted");
    Ok(best.output)
}

/// One synthesis-mapping round: its mapping, and whether it beat every earlier round on
/// the goal's score.
#[derive(Clone, Debug)]
pub struct SynthRound {
    pub output: FpgaSynthOutput,
    pub accepted: bool,
}

/// [`synthesize`], returning the mapping of every round it ran in order. The rounds stop
/// after the first one that does not improve the score, or after `params.rounds`.
pub fn synthesize_rounds(
    aig: &Aig,
    params: &FpgaSynthParams,
) -> Result<Vec<SynthRound>, FpgaSynthError> {
    let mut rounds = Vec::new();
    synthesize_each_round(aig, params, |r| rounds.push(r))?;
    Ok(rounds)
}

/// [`synthesize_rounds`], handing each round to `on_round` as soon as it is computed.
pub fn synthesize_each_round(
    aig: &Aig,
    params: &FpgaSynthParams,
    mut on_round: impl FnMut(SynthRound),
) -> Result<(), FpgaSynthError> {
    let library = params.arch.build_library()?;
    let timing = params.timing.resolve(aig)?;
    let base_aig = sweep_input(aig)?;
    if base_aig.num_ands() == 0 {
        on_round(SynthRound {
            output: wires_output(base_aig, &library, &timing),
            accepted: true,
        });
        return Ok(());
    }
    each_round_on_swept(
        &base_aig,
        &library,
        params,
        &timing,
        mfs_growth(params.goal),
        &mut on_round,
    )
}

/// Strashes `aig`, drops dangling logic and merges SAT-proved equivalent nodes, keeping every
/// CI and CO in order.
fn sweep_input(aig: &Aig) -> Result<Aig, FpgaSynthError> {
    let design = Design::new(strash_and_cleanup(aig), None, None, None, None)?;
    let swept = sweep(&design, &DchParams::default(), BatSat::default)?
        .aig()
        .clone();
    assert_eq!(swept.cis().len(), aig.cis().len(), "sweep keeps every CI");
    Ok(swept)
}

/// The output of an AIG without ANDs: every CO is a CI or a constant, so no LUT is needed.
fn wires_output(aig: Aig, library: &LutLibrary, timing: &Timing) -> FpgaSynthOutput {
    let mapping = LutMapping::default();
    let score = score_mapping(&aig, &mapping, library, timing);
    output_of(aig, mapping, score)
}

fn output_of(aig: Aig, mapping: LutMapping, score: Score) -> FpgaSynthOutput {
    FpgaSynthOutput {
        aig,
        mapping,
        area: score.area,
        luts: score.luts,
        edges: score.edges,
        depth: score.depth,
        delay: score.delay,
    }
}

fn rounds_on_swept(
    base_aig: &Aig,
    library: &LutLibrary,
    params: &FpgaSynthParams,
    timing: &Timing,
    mfs_growth: u32,
) -> Result<Vec<SynthRound>, FpgaSynthError> {
    let mut rounds = Vec::new();
    each_round_on_swept(base_aig, library, params, timing, mfs_growth, &mut |r| {
        rounds.push(r)
    })?;
    Ok(rounds)
}

fn each_round_on_swept(
    base_aig: &Aig,
    library: &LutLibrary,
    params: &FpgaSynthParams,
    timing: &Timing,
    mfs_growth: u32,
    on_round: &mut impl FnMut(SynthRound),
) -> Result<(), FpgaSynthError> {
    let k = library.max_lut_size();

    // Stage 1: AIG optimization & choice snapshots.
    let snapshots = match params.goal {
        SynthGoal::Delay => {
            let opt = dc2(base_aig, &Dc2Params::default())?;
            let opt = resub_aig(
                &opt,
                &ResubParams {
                    max_cut_size: 8,
                    use_zeros: false,
                    update_level: true,
                    ..ResubParams::default()
                },
            )?;
            dch_snapshots(
                &opt,
                &DchSnapshotParams {
                    light_synthesis: false,
                },
            )?
        }
        SynthGoal::Area => area_optimize_aig(base_aig)?,
        SynthGoal::Balanced { .. } => {
            let mut snaps = area_optimize_aig(base_aig)?;
            let bal = balance_aig(&snaps[0], true)?;
            snaps.insert(1, bal);
            snaps
        }
    };

    // Stage 2 & 3: Choice LUT mapping + post-mapping lutpack / MFS.
    let (mapped_aig, mapping) = map_choices(&snapshots, library, params, timing)?;
    let (mut best_aig, first_mapping) =
        post_optimize(mapped_aig, mapping, k, params.goal, mfs_growth)?;
    let mut best_score = score_mapping(&best_aig, &first_mapping, library, timing);
    on_round(SynthRound {
        output: output_of(best_aig.clone(), first_mapping, best_score),
        accepted: true,
    });

    // Stage 4: Synthesis-mapping feedback rounds (re-import SAT don't-care simplifications).
    let dc2_area = Dc2Params {
        update_level: matches!(params.goal, SynthGoal::Delay),
        ci_levels: None,
    };
    let anchor_aig = snapshots[0].clone();
    for _ in 1..params.rounds {
        let fb_clean = strash_and_cleanup(&best_aig);
        let fb_opt = dc2(&fb_clean, &dc2_area)?;
        let fb_opt = resub_aig(
            &fb_opt,
            &ResubParams {
                max_cut_size: 8,
                use_zeros: true,
                update_level: matches!(params.goal, SynthGoal::Delay),
                ..ResubParams::default()
            },
        )?;
        let fb_opt = dc2(&fb_opt, &dc2_area)?;
        let mut fb_snaps = vec![fb_opt, fb_clean, anchor_aig.clone()];
        if matches!(params.goal, SynthGoal::Balanced { .. }) {
            fb_snaps.push(balance_aig(&fb_snaps[0], true)?);
        }
        let (cand_aig, cand_mapping) = map_choices(&fb_snaps, library, params, timing)?;
        let (cand_aig, cand_mapping) =
            post_optimize(cand_aig, cand_mapping, k, params.goal, mfs_growth)?;
        let cand_score = score_mapping(&cand_aig, &cand_mapping, library, timing);
        let accepted = is_better(cand_score, best_score, params.goal);
        on_round(SynthRound {
            output: output_of(cand_aig.clone(), cand_mapping, cand_score),
            accepted,
        });
        if !accepted {
            break;
        }
        best_aig = cand_aig;
        best_score = cand_score;
    }
    Ok(())
}
