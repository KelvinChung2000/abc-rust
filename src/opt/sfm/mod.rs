//! `&mfs`: SAT-based resubstitution of a LUT-mapped network with don't-cares from a
//! window around each node (ABC's `opt/sfm` driven by `aig/gia/giaMfs.c`).

mod cnf;
mod extract;
mod insert;
mod ntk;
mod resub;
mod screen;
mod sim;
mod solve;
mod window;

use thiserror::Error;

use crate::aig::Var;
use crate::design::Design;
use crate::map::{LutMapping, MappingError};
use crate::sat::SatSolver;

/// Truth tables of interpolants span at most this many variables (ABC's `SFM_FANIN_MAX`).
const SFM_FANIN_MAX: usize = 12;

/// Largest LUT and white box `&mfs` accepts.
const MAX_SUPPORT: usize = 15;

/// Port of Sfm_Par_t (sfm.h). [`Default`] is `Sfm_ParSetDefault` with the overrides of
/// `Abc_CommandAbc9Mfs` (abc.c), i.e. `&mfs` without flags.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MfsParams {
    /// TFO levels above the pivot included in the window; 0 disables the TFO (`-W`).
    pub tfo_levels: u32,
    /// Fanout count beyond which a node is a window root; also caps the fanouts scanned
    /// for divisors, where 0 means no cap (`-F`).
    pub fanout_max: usize,
    /// Nodes above this level are not tried (`-D`; ABC's 0 is `None`).
    pub depth_max: Option<u32>,
    /// Window and divisor limit (`-M`; ABC's 0 is `None`).
    pub window_size_max: Option<usize>,
    /// Allowed growth of the maximum level (`-L`).
    pub growth_level: u32,
    /// Conflicts per SAT call (`-C`; ABC's 0 is `None`).
    pub conflict_limit: Option<u64>,
    /// Stop after trying this many nodes (`-N`; ABC's 0 is `None`).
    pub nodes_max: Option<usize>,
    /// Only remove redundant fanins, never substitute (`-d`).
    pub rr_only: bool,
    /// Only try fanins with a single fanout (`-a`).
    pub area_only: bool,
    /// Keep every box, not only those reachable from the POs (`-b`).
    pub all_boxes: bool,
    /// When set, allows replacing a single-fanout fanin with up to 2 divisors as long as
    /// the pivot's fanin count does not exceed `max_lut_size`.
    pub max_lut_size: Option<usize>,
}

impl Default for MfsParams {
    fn default() -> MfsParams {
        MfsParams {
            tfo_levels: 5,
            fanout_max: 30,
            depth_max: Some(100),
            window_size_max: Some(2000),
            growth_level: 0,
            conflict_limit: Some(5000),
            nodes_max: None,
            rr_only: false,
            area_only: false,
            all_boxes: false,
            max_lut_size: None,
        }
    }
}

/// Reasons `&mfs` refuses to run. ABC prints the message, returns no network, and its
/// frame keeps the current AIG.
/// An input Abc_CommandAbc9Mfs or Gia_ManPerformMfs refuses; ABC prints the message and
/// keeps the network.
#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum MfsRejection {
    #[error(
        "The current mapping has nodes with more than 15 inputs. Cannot use \"mfs\" (LUT at {root:?} has {leaves} leaves)."
    )]
    LutTooLarge { root: Var, leaves: usize },
    /// Boxes without a box AIG (Yosys writes the `a` section only when `$abc9_holes`
    /// exists).
    #[error("Timing manager is given but there is no GIA of boxes.")]
    MissingBoxAig,
    #[error(
        "Currently \"&mfs\" cannot process the network containing white-boxes with more than 15 inputs ({inputs} box AIG CIs)."
    )]
    WhiteBoxTooWide { inputs: usize },
}

#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum MfsError {
    #[error(transparent)]
    Rejected(#[from] MfsRejection),
    #[error("invalid LUT mapping: {0}")]
    InvalidMapping(#[from] MappingError),
}

/// Result of [`mfs`].
#[derive(Clone, Debug)]
pub struct MfsOutput {
    pub design: Design,
    pub mapping: LutMapping,
    /// Nodes changed by resubstitution; 0 means the input came back unchanged.
    pub changed_nodes: usize,
}

/// The rejection that ends `&mfs` before any work, in ABC's order.
fn check_inputs(design: &Design, mapping: &LutMapping) -> Result<(), MfsRejection> {
    if let Some(lut) = mapping
        .luts
        .iter()
        .find(|lut| lut.leaves.len() > MAX_SUPPORT)
    {
        return Err(MfsRejection::LutTooLarge {
            root: lut.root,
            leaves: lut.leaves.len(),
        });
    }
    // Source 4161992 rejects only with boxes; the Yosys 0.68 yosys-abc binary also rejects
    // a timing manager and zero boxes, which skips `&mfs` on every generic-flow run.
    if design.timing().is_some() {
        match design.box_aig() {
            None if design.box_num() > 0 => return Err(MfsRejection::MissingBoxAig),
            Some(box_aig) if box_aig.cis().len() > MAX_SUPPORT => {
                return Err(MfsRejection::WhiteBoxTooWide {
                    inputs: box_aig.cis().len(),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Port of Abc_CommandAbc9Mfs (abc.c) and Gia_ManPerformMfs (giaMfs.c).
pub fn mfs<S: SatSolver>(
    design: &Design,
    mapping: &LutMapping,
    params: &MfsParams,
    new_solver: impl Fn() -> S + Sync,
) -> Result<MfsOutput, MfsError> {
    check_inputs(design, mapping)?;
    mapping.validate(design.aig(), MAX_SUPPORT)?;
    let (mut ntk, extraction) = extract::extract(design, mapping);
    let workers = rayon::ThreadPoolBuilder::new()
        .build()
        .expect("the system can start one thread per core");
    let changed_nodes = workers.install(|| resub::perform(&mut ntk, params, &new_solver));
    if changed_nodes == 0 {
        return Ok(MfsOutput {
            design: design.clone(),
            mapping: mapping.clone(),
            changed_nodes,
        });
    }
    let (design, mapping) = insert::insert(design, &ntk, &extraction, params.all_boxes);
    Ok(MfsOutput {
        design,
        mapping,
        changed_nodes,
    })
}
