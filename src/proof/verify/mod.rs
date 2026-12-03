//! Port of `&verify` (Abc_CommandAbc9Verify in abcCec.c, Gia_ManVerifyWithBoxes in giaTim.c):
//! equivalence of the current design and the spec it was read from, through the boxes.

mod comb;

use std::cmp::Ordering;
use std::fmt;
use std::num::NonZeroU32;

use thiserror::Error;

use crate::aig::dup::{copy_lit, start_values};
use crate::aig::seq::SeqAig;
use crate::aig::strash::Strash;
use crate::aig::{Lit, Var};
use crate::design::dup::{Collapsed, dup_collapse, order_with_boxes};
use crate::design::sweep::check_normalized;
use crate::design::{Design, DesignError, ObjIdMap};
use crate::proof::dch::DchError;
use crate::proof::scorr::{CorrParams, ScorrError, correspondence_classes};
use comb::{Sides, comb_miter, name_mapping, prove};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum VerifyMode {
    /// Combinational equivalence; `obj_id_map` is `-y`.
    Combinational { obj_id_map: bool },
    /// Sequential equivalence from the all-zero state (`-s`).
    Sequential,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct VerifyParams {
    pub mode: VerifyMode,
    /// Conflicts per SAT call (`-C`, `nBTLimit`).
    pub conflict_limit: NonZeroU32,
}

impl Default for VerifyParams {
    fn default() -> Self {
        VerifyParams {
            mode: VerifyMode::Combinational { obj_id_map: false },
            conflict_limit: NonZeroU32::new(1000).expect("1000 is non-zero"),
        }
    }
}

/// The spec as `&read` builds it, with the copy of each of its file's AIGER vars.
#[derive(Clone, Debug)]
pub struct Spec {
    pub design: Design,
    pub file_copies: Vec<Option<Lit>>,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Side {
    Spec,
    Implementation,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Side::Spec => "spec",
            Side::Implementation => "design",
        })
    }
}

#[derive(Error, Debug)]
pub enum VerifyError {
    #[error("the {0} has boxes but no box logic")]
    NoBoxLogic(Side),
    #[error("the spec has {spec} boxes, fewer than the {implementation} of the design")]
    SpecHasFewerBoxes { spec: usize, implementation: usize },
    #[error("the boxes of the spec and the design cannot be aligned through their copies")]
    UnalignedBoxes,
    #[error("the spec has {spec} {terminal}s, the design {implementation}")]
    TerminalCount {
        terminal: &'static str,
        spec: usize,
        implementation: usize,
    },
    #[error("{side}: {source}")]
    Design {
        side: Side,
        #[source]
        source: DesignError,
    },
    #[error("Networks are NOT EQUIVALENT: output {output} differs")]
    NotEquivalent { output: usize },
    #[error(
        "Networks are UNDECIDED: output {output} is not decided within {conflict_limit} conflicts; raise -C"
    )]
    Undecided {
        output: usize,
        conflict_limit: NonZeroU32,
    },
    #[error(
        "Networks are UNDECIDED: signal correspondence with up to {frames} frames proves {proved} of {outputs} outputs"
    )]
    SequentialUndecided {
        proved: usize,
        outputs: usize,
        frames: usize,
    },
    #[error("SAT sweeping of the miter failed: {0}")]
    Sweep(#[from] DchError),
    #[error("signal correspondence on the miter failed: {0}")]
    Correspondence(#[from] ScorrError),
}

const SEQ_FRAMES: [usize; 3] = [1, 2, 4];

fn collapse(
    design: &Design,
    side: Side,
    box_present: Option<&[bool]>,
    seq: bool,
) -> Result<Collapsed, VerifyError> {
    let aig = design.aig();
    if design.box_num() == 0 {
        return Ok(Collapsed {
            seq: SeqAig::new(aig.clone(), 0),
            values: (0..aig.num_vars())
                .map(|index| Some(Lit::new(Var::from_index(index), false)))
                .collect(),
            cos: (0..aig.cos().len()).map(Some).collect(),
        });
    }
    if design.box_aig().is_none() {
        return Err(VerifyError::NoBoxLogic(side));
    }
    let tim = design
        .timing()
        .expect("a design with boxes has a timing manager");
    let in_side = |source| VerifyError::Design { side, source };
    check_normalized(aig).map_err(in_side)?;
    order_with_boxes(aig, None, tim).map_err(|e| in_side(e.into()))?;
    dup_collapse(design, box_present, seq).map_err(in_side)
}

fn check_counts(
    terminal: &'static str,
    spec: usize,
    implementation: usize,
) -> Result<(), VerifyError> {
    if spec == implementation {
        Ok(())
    } else {
        Err(VerifyError::TerminalCount {
            terminal,
            spec,
            implementation,
        })
    }
}

/// The spec boxes the design kept (`vBoxPres`), or `None` when every spec box is collapsed.
/// A design without boxes kept none, so every spec black box is swept; ABC aligns only when
/// the design has boxes and otherwise fails the miter on the CI count.
fn align_boxes(spec: &Design, implementation: &Design) -> Result<Option<Vec<bool>>, VerifyError> {
    let Some(spec_tim) = spec.timing().filter(|tim| tim.black_box_num() > 0) else {
        return Ok(None);
    };
    let Some(impl_tim) = implementation.timing().filter(|tim| tim.box_num() > 0) else {
        return Ok(Some(vec![false; spec_tim.box_num()]));
    };
    match spec_tim.box_num().cmp(&impl_tim.box_num()) {
        Ordering::Less => Err(VerifyError::SpecHasFewerBoxes {
            spec: spec_tim.box_num(),
            implementation: impl_tim.box_num(),
        }),
        Ordering::Equal => Ok(None),
        Ordering::Greater => spec_tim
            .align_two(impl_tim)
            .map(Some)
            .ok_or(VerifyError::UnalignedBoxes),
    }
}

/// Port of Gia_ManVerifyWithBoxes (giaTim.c). Returns the object ID mapping when `params`
/// asks for it; fails on any verdict other than equivalence.
pub fn verify_with_boxes(
    implementation: &Design,
    spec: &Spec,
    params: &VerifyParams,
) -> Result<Option<ObjIdMap>, VerifyError> {
    let box_present = align_boxes(&spec.design, implementation)?;
    let seq = params.mode == VerifyMode::Sequential;
    let spec_side = collapse(&spec.design, Side::Spec, box_present.as_deref(), seq)?;
    let impl_side = collapse(implementation, Side::Implementation, None, seq)?;
    let (spec_aig, impl_aig) = (spec_side.seq.aig(), impl_side.seq.aig());
    match params.mode {
        VerifyMode::Sequential if spec_side.seq.num_regs() + impl_side.seq.num_regs() > 0 => {
            prove_sequential(&spec_side.seq, &impl_side.seq, params.conflict_limit)?;
            Ok(None)
        }
        mode => {
            check_counts("CI", spec_aig.cis().len(), impl_aig.cis().len())?;
            check_counts("CO", spec_aig.cos().len(), impl_aig.cos().len())?;
            let miter = comb_miter(spec_aig, impl_aig);
            let reprs = prove(&miter, params.conflict_limit)?;
            let sides = Sides {
                spec: &spec_side,
                implementation: &impl_side,
            };
            Ok((mode == VerifyMode::Combinational { obj_id_map: true })
                .then(|| name_mapping(spec, &sides, &miter, &reprs)))
        }
    }
}

/// Port of Gia_ManMiter (giaDup.c) with `fDualOut = 0`, `fSeq = 1`.
fn seq_miter(spec: &SeqAig, implementation: &SeqAig) -> Result<SeqAig, VerifyError> {
    check_counts("PI", spec.num_pis(), implementation.num_pis())?;
    check_counts("PO", spec.num_pos(), implementation.num_pos())?;
    let mut new = Strash::new();
    let mut spec_values = start_values(spec.aig().num_vars());
    let mut impl_values = start_values(implementation.aig().num_vars());
    for (&spec_pi, &impl_pi) in spec.pis().iter().zip(implementation.pis()) {
        let pi = new.add_ci();
        spec_values[spec_pi.index()] = Some(pi);
        impl_values[impl_pi.index()] = Some(pi);
    }
    for (side, values) in [(spec, &mut spec_values), (implementation, &mut impl_values)] {
        for &ro in side.ros() {
            values[ro.index()] = Some(new.add_ci());
        }
    }
    for (side, values) in [(spec, &mut spec_values), (implementation, &mut impl_values)] {
        for var in side.aig().and_vars() {
            let (fanin0, fanin1) = side.aig().fanins(var);
            values[var.index()] = Some(new.and(copy_lit(values, fanin0), copy_lit(values, fanin1)));
        }
    }
    for (&spec_po, &impl_po) in spec.pos().iter().zip(implementation.pos()) {
        let xor = new.xor(
            copy_lit(&spec_values, spec_po),
            copy_lit(&impl_values, impl_po),
        );
        new.add_co(xor);
    }
    for (side, values) in [(spec, &spec_values), (implementation, &impl_values)] {
        for reg in 0..side.num_regs() {
            new.add_co(copy_lit(values, side.ri(reg)));
        }
    }
    Ok(SeqAig::new(
        new.into_aig(),
        spec.num_regs() + implementation.num_regs(),
    ))
}

/// Port of the induction stage of Fra_FraigSec (fraSec.c).
fn prove_sequential(
    spec: &SeqAig,
    implementation: &SeqAig,
    conflict_limit: NonZeroU32,
) -> Result<(), VerifyError> {
    let miter = seq_miter(spec, implementation)?;
    let phases = miter.aig().phases();
    let value = |lit: Lit| phases[lit.var().index()] ^ lit.is_complemented();
    if let Some(output) = miter.pos().iter().position(|&po| value(po)) {
        return Err(VerifyError::NotEquivalent { output });
    }
    let mut proved = 0;
    for frames in SEQ_FRAMES {
        let params = CorrParams {
            frames,
            conflict_limit: conflict_limit.get(),
            ..CorrParams::default()
        };
        let classes = correspondence_classes(&miter, &params)?;
        proved = miter
            .pos()
            .iter()
            .filter(|po| po.var() == Var::CONST || classes.is_const(po.var()))
            .count();
        if proved == miter.num_pos() {
            return Ok(());
        }
    }
    Err(VerifyError::SequentialUndecided {
        proved,
        outputs: miter.num_pos(),
        frames: SEQ_FRAMES[SEQ_FRAMES.len() - 1],
    })
}
