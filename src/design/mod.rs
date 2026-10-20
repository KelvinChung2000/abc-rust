//! A GIA with the data ABC keeps beside it for an XAIG: the timing manager (`pManTime`), the
//! box AIG (`pAigExtra`), the flop clock domains (`vRegClasses`) and flop inits (`vRegInits`).
//! `Gia_ManRegNum` is 0, as for every XAIG: flops are boxes whose outputs are the last Tim PIs
//! and whose inputs are the last Tim POs.

pub mod dup;
pub mod sweep;

use thiserror::Error;

use crate::aig::{Aig, Node};
use crate::tim::TimingManager;

/// A flop's clock-domain class from the XAIG `r` section (`vRegClasses`, 1-based). Flops merge
/// only within one non-zero domain; domain 0 marks a flop that must not be merged.
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ClockDomain(pub u32);

impl ClockDomain {
    pub const UNMERGEABLE: ClockDomain = ClockDomain(0);
}

/// A flop's initial value from the XAIG `s` section (`vRegInits`: 0, 1, 2).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum FlopInit {
    Zero,
    One,
    Undefined,
}

impl FlopInit {
    pub fn from_raw(raw: u32) -> Option<FlopInit> {
        match raw {
            0 => Some(FlopInit::Zero),
            1 => Some(FlopInit::One),
            2 => Some(FlopInit::Undefined),
            _ => None,
        }
    }

    pub fn raw(self) -> u32 {
        match self {
            FlopInit::Zero => 0,
            FlopInit::One => 1,
            FlopInit::Undefined => 2,
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DesignError {
    #[error("the AIG has {aig} {terminal}s, the timing manager {timing}")]
    TerminalCount {
        terminal: &'static str,
        aig: usize,
        timing: usize,
    },
    #[error("the box AIG has {found} COs, the boxes have {expected} outputs")]
    BoxAigOutputs { found: usize, expected: usize },
    #[error("white box {box_index} has {inputs} inputs but the box AIG has only {cis} CIs")]
    BoxAigInputs {
        box_index: usize,
        inputs: usize,
        cis: usize,
    },
    #[error("{classes} register classes exceed the {limit} Tim PIs or POs")]
    TooManyRegisters { classes: usize, limit: usize },
    #[error("{inits} register inits for {classes} register classes")]
    RegisterInits { inits: usize, classes: usize },
    #[error("register data is given without a timing manager")]
    RegistersWithoutTiming,
    #[error("Timing manager is given but there is no GIA of boxes.")]
    MissingBoxAig,
    #[error("CI {position} is var {found}; an AIG with boxes must list its CIs first")]
    NotNormalized { position: usize, found: usize },
    #[error(
        "boxes are not in topological order: input {input} of box {box_index} depends on CI {ci}, an output of a later box"
    )]
    BoxOrder {
        box_index: usize,
        input: usize,
        ci: usize,
    },
    #[error("box {box_index} has {inputs} inputs and {outputs} outputs; ABC needs both non-zero")]
    EmptyBoxSide {
        box_index: usize,
        inputs: usize,
        outputs: usize,
    },
    #[error("the input of flop {flop} is not driven directly by a CI (its flop box output)")]
    FlopInputNotBoxOutput { flop: usize },
    #[error("an output of white box {box_index} reads box AIG CI {input}, past the box inputs")]
    BoxAigReadsMissingInput { box_index: usize, input: usize },
    #[error(
        "flop {flop} has initial value {init:?}; only zero-init flops are supported (Gia_ManDupZeroUndc is not ported)"
    )]
    UnsupportedFlopInit { flop: usize, init: FlopInit },
}

/// An AIG plus the data ABC keeps beside a `Gia_Man_t` (see the module docs).
///
/// Invariants checked by [`Design::new`]: CI and CO counts match the timing manager, the box
/// AIG has one CO per box output, every register class has a Tim PI and PO, and inits come one
/// per register class.
#[derive(Clone, Debug)]
pub struct Design {
    aig: Aig,
    timing: Option<TimingManager>,
    box_aig: Option<Aig>,
    reg_classes: Option<Vec<ClockDomain>>,
    reg_inits: Option<Vec<FlopInit>>,
}

impl Design {
    pub fn new(
        aig: Aig,
        timing: Option<TimingManager>,
        box_aig: Option<Aig>,
        reg_classes: Option<Vec<ClockDomain>>,
        reg_inits: Option<Vec<FlopInit>>,
    ) -> Result<Design, DesignError> {
        if let Some(tim) = &timing {
            if aig.cis().len() != tim.ci_num() {
                return Err(DesignError::TerminalCount {
                    terminal: "CI",
                    aig: aig.cis().len(),
                    timing: tim.ci_num(),
                });
            }
            if aig.cos().len() != tim.co_num() {
                return Err(DesignError::TerminalCount {
                    terminal: "CO",
                    aig: aig.cos().len(),
                    timing: tim.co_num(),
                });
            }
            if let Some(box_aig) = &box_aig
                && tim.box_num() > 0
            {
                let outputs = tim.ci_num() - tim.pi_num();
                if box_aig.cos().len() != outputs {
                    return Err(DesignError::BoxAigOutputs {
                        found: box_aig.cos().len(),
                        expected: outputs,
                    });
                }
            }
            if let Some(classes) = &reg_classes {
                let limit = tim.pi_num().min(tim.po_num());
                if classes.len() > limit {
                    return Err(DesignError::TooManyRegisters {
                        classes: classes.len(),
                        limit,
                    });
                }
            }
        } else if reg_classes.is_some() || reg_inits.is_some() {
            return Err(DesignError::RegistersWithoutTiming);
        }
        if let Some(inits) = &reg_inits {
            let classes = reg_classes.as_ref().map_or(0, Vec::len);
            if inits.len() != classes {
                return Err(DesignError::RegisterInits {
                    inits: inits.len(),
                    classes,
                });
            }
        }
        Ok(Design {
            aig,
            timing,
            box_aig,
            reg_classes,
            reg_inits,
        })
    }

    /// An AIG without timing manager, boxes or registers.
    pub fn plain(aig: Aig) -> Design {
        Design {
            aig,
            timing: None,
            box_aig: None,
            reg_classes: None,
            reg_inits: None,
        }
    }

    pub fn aig(&self) -> &Aig {
        &self.aig
    }

    pub fn into_aig(self) -> Aig {
        self.aig
    }

    pub fn timing(&self) -> Option<&TimingManager> {
        self.timing.as_ref()
    }

    /// The box AIG (`pAigExtra`): CI `k` is input `k` of whichever box is evaluated, CO `j` is
    /// box-output CI `pi_num + j`.
    pub fn box_aig(&self) -> Option<&Aig> {
        self.box_aig.as_ref()
    }

    pub fn reg_classes(&self) -> Option<&[ClockDomain]> {
        self.reg_classes.as_deref()
    }

    pub fn reg_inits(&self) -> Option<&[FlopInit]> {
        self.reg_inits.as_deref()
    }

    /// Arrival time of each CI (`Tim_Obj_t::timeArr`); 0 without a timing manager.
    pub fn ci_arrivals(&self) -> Vec<f32> {
        match &self.timing {
            Some(tim) => tim.cis().iter().map(|obj| obj.arrival).collect(),
            None => vec![0.0; self.aig.cis().len()],
        }
    }

    /// Port of Gia_ManBoxNum (giaTim.c).
    pub fn box_num(&self) -> usize {
        self.timing.as_ref().map_or(0, TimingManager::box_num)
    }

    /// Port of Gia_ManRegBoxNum (giaTim.c).
    pub fn reg_box_num(&self) -> usize {
        self.reg_classes.as_ref().map_or(0, Vec::len)
    }

    /// Port of Gia_ManClockDomainNum (giaTim.c): non-zero domains that own at least one flop.
    pub fn clock_domain_num(&self) -> usize {
        let Some(classes) = &self.reg_classes else {
            return 0;
        };
        let max = classes.iter().map(|d| d.0).max().unwrap_or(0);
        (1..=max)
            .filter(|&d| classes.contains(&ClockDomain(d)))
            .count()
    }

    /// Port of Gia_ManLevelWithBoxes (giaTim.c) with `nAnd2Delay = 1`: the level of every var,
    /// where a PI starts at its truncated arrival and a box output at the latest box input level
    /// plus the truncated delay of its arc. Vars outside every CO cone keep level 0. ABC falls
    /// back to levels without boxes when the boxes are out of order; here that is an error.
    ///
    /// # Panics
    /// If the design has no timing manager, or a PI arrival is negative.
    pub fn level_with_boxes(&self) -> Result<Vec<u32>, DesignError> {
        let tim = self
            .timing
            .as_ref()
            .expect("Gia_ManLevelWithBoxes needs a timing manager");
        if let Some(position) =
            (0..self.aig.cis().len()).find(|&i| self.aig.cis()[i].index() != i + 1)
        {
            return Err(DesignError::NotNormalized {
                position,
                found: self.aig.cis()[position].index(),
            });
        }
        let order = dup::order_with_boxes(&self.aig, None, tim)?;
        let mut levels = vec![0u32; self.aig.num_vars()];
        let mut co_levels = vec![0u32; self.aig.cos().len()];
        for (ci, obj) in self.aig.cis()[..tim.pi_num()].iter().zip(tim.cis()) {
            assert!(
                obj.arrival >= 0.0 && obj.arrival < u32::MAX as f32,
                "CI arrival {} is not a level",
                obj.arrival
            );
            // Gia_ObjSetLevel truncates the float to int.
            levels[ci.index()] = obj.arrival as u32;
        }
        for item in order {
            match item {
                dup::OrderItem::Co(co) => {
                    co_levels[co] = levels[self.aig.cos()[co].var().index()];
                }
                dup::OrderItem::Obj(var) => match self.aig.node(var) {
                    Node::And { fanin0, fanin1 } => {
                        levels[var.index()] =
                            1 + levels[fanin0.var().index()].max(levels[fanin1.var().index()]);
                    }
                    Node::Ci { position } => {
                        let Some(box_index) = tim.box_for_ci(position) else {
                            continue;
                        };
                        let b = &tim.boxes()[box_index];
                        let table = tim.delay_tables()[b.delay_table]
                            .as_ref()
                            .expect("every box has a delay table");
                        assert_eq!(table.inputs, b.inputs, "delay table width mismatch");
                        let output = position - b.output_first;
                        // `(int)pDelayTable[...]` truncates each delay; LevelMax starts at 0.
                        levels[var.index()] = b
                            .input_range()
                            .enumerate()
                            .filter_map(|(input, co)| {
                                table
                                    .delay(output, input)
                                    .map(|delay| co_levels[co] + delay as u32)
                            })
                            .fold(0, u32::max);
                    }
                    Node::Const => unreachable!("the constant is not ordered"),
                },
            }
        }
        Ok(levels)
    }

    /// Port of Gia_ManTransferTiming (giaTim.c): the same timing manager, box AIG and register
    /// data around a new AIG.
    pub fn with_aig(&self, aig: Aig) -> Result<Design, DesignError> {
        Design::new(
            aig,
            self.timing.clone(),
            self.box_aig.clone(),
            self.reg_classes.clone(),
            self.reg_inits.clone(),
        )
    }
}
