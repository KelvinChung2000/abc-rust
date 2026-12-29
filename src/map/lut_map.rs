//! `&if` LUT mapping as Yosys abc9 runs it: `Abc_CommandAbc9If` (abc.c), `Gia_ManPerformMapping` and
//! `Gia_ManFromIfLogic` (giaIf.c) around the map/if mapper.

use thiserror::Error;

use crate::aig::choice::ChoiceAig;
use crate::aig::{Aig, Lit, Node, Var};
use crate::io::LutLibrary;
use crate::map::mapper::Mapper;
use crate::map::mapping::{Lut, LutMapping};
use crate::map::subject::{Step, Subject};
use crate::map::wires::NodeWires;
use crate::tim::TimingManager;

/// `IF_MAX_LUTSIZE` (if.h).
const MAX_LUT_SIZE: usize = 32;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MapLutParams {
    /// `-W`: added to every LUT pin delay.
    pub wire_delay: f32,
    /// `-D`: required arrival at every PO; `None` keeps the best delay found.
    pub delay_target: Option<f32>,
    /// `-R`: relax the first delay found by this many percent.
    pub relax_ratio: u32,
    /// `-C`: priority cuts kept per node.
    pub cuts_per_node: usize,
    /// `-F`
    pub area_flow_iterations: u32,
    /// `-A`
    pub exact_area_iterations: u32,
    /// `-e` (`fEdge`)
    pub edge_recovery: bool,
    /// `-p` (`fPreprocess`): three delay rounds with different cut orders before area recovery.
    pub preprocess: bool,
    /// `-r` (`fExpRed`): expand-reduce after each round; off whenever the input has choices.
    pub expand_reduce: bool,
    /// `-a` (`fAreaOnly`): prioritize LUT area from the first round and leave required
    /// arrival times unconstrained unless `delay_target` or `relax_ratio` is set.
    pub area_only: bool,
}

impl Default for MapLutParams {
    /// Port of `Gia_ManSetIfParsDefault` (giaIf.c).
    fn default() -> Self {
        MapLutParams {
            wire_delay: 0.0,
            delay_target: None,
            relax_ratio: 0,
            cuts_per_node: 8,
            area_flow_iterations: 1,
            exact_area_iterations: 2,
            edge_recovery: true,
            preprocess: true,
            expand_reduce: true,
            area_only: false,
        }
    }
}

#[derive(Error, Clone, PartialEq, Debug)]
pub enum MapError {
    #[error("{arrivals} input arrival times were given for {cis} CIs; give one per CI")]
    ArrivalCount { cis: usize, arrivals: usize },
    #[error("cuts_per_node is {cuts}; &if -C accepts 1 to 4095")]
    CutsPerNode { cuts: usize },
    #[error("the LUT library's largest LUT has {size} inputs; &if needs 2 to {MAX_LUT_SIZE}")]
    LutSize { size: usize },
    #[error("delay target {target} is not positive")]
    DelayTarget { target: f32 },
    #[error("wire delay {wire_delay} is negative")]
    WireDelay { wire_delay: f32 },
    #[error(
        "the timing manager has {timing_cis} CIs and {timing_cos} COs but the AIG has {cis} and {cos}"
    )]
    TimingShape {
        timing_cis: usize,
        timing_cos: usize,
        cis: usize,
        cos: usize,
    },
    #[error(
        "positions were given for {vars} vars and {placed_cos} COs but the AIG has {aig_vars} and {cos}"
    )]
    WireShape {
        vars: usize,
        placed_cos: usize,
        aig_vars: usize,
        cos: usize,
    },
    #[error(
        "boxes are not in topological order: input {input} of box {box_index} depends on CI {ci}, an output of a later box"
    )]
    BoxOrder {
        box_index: usize,
        input: usize,
        ci: usize,
    },
    #[error(
        "CO {co} is driven by AND {driver:?}, which folds to another node; fold constant fanins before mapping"
    )]
    CoDrivenByFoldedAnd { co: usize, driver: Var },
    #[error("cannot rebuild the logic of the LUT at choice node {node:?} from its leaves")]
    LocalAig { node: Var },
}

/// The round letter of `&if -v`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RoundKind {
    /// `P`: a delay round with `fPreprocess`.
    Preprocess,
    /// `D`
    Delay,
    /// `F`
    AreaFlow,
    /// `A`
    ExactArea,
    /// `E`: expand-reduce.
    ExpandReduce,
}

/// One `&if -v` line.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RoundReport {
    pub kind: RoundKind,
    /// `RequiredGlo` (`Del`).
    pub delay: f32,
    /// `AreaGlo` (`Ar`).
    pub area: f32,
    /// `nNets` (`Edge`).
    pub edges: usize,
    /// `nCutsMerged` (`Cut`); an `E` line repeats the previous round's count.
    pub cuts_merged: u64,
}

/// What ABC prints as a warning and maps through.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MapWarning {
    /// "Cannot meet the target required times. Mapping continues anyway."
    DelayTargetMissed { target: f32, achieved: f32 },
    /// "Node ... has delay exceeding the required times."; `node` is an input var.
    NodeDelayExceedsRequired {
        node: Var,
        delay: f32,
        required: f32,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum Network<'a> {
    Plain(&'a Aig),
    Choices(&'a ChoiceAig),
}

#[derive(Clone, Copy, Debug)]
pub struct MapInput<'a> {
    pub network: Network<'a>,
    pub timing: &'a TimingManager,
    /// Wire delays between the vars of `network`, on top of [`MapLutParams::wire_delay`].
    pub wires: Option<&'a NodeWires<'a>>,
}

#[derive(Clone, Debug)]
pub enum MappedNetwork {
    /// LUTs over the vars of a [`Network::Plain`] input.
    OnInput(LutMapping),
    /// A choice input is rebuilt from the chosen structures (`Gia_ManFromIfLogic`).
    Rebuilt { aig: Aig, mapping: LutMapping },
}

#[derive(Clone, Debug)]
pub struct MapOutcome {
    pub mapped: MappedNetwork,
    pub rounds: Vec<RoundReport>,
    pub warnings: Vec<MapWarning>,
    /// `FinalDelay`
    pub delay: f32,
    /// `FinalArea`
    pub area: f32,
}

/// Maps a plain AIG without boxes; `input_arrival` has one entry per CI.
pub fn map_luts(
    aig: &Aig,
    library: &LutLibrary,
    input_arrival: &[f32],
    params: &MapLutParams,
) -> Result<LutMapping, MapError> {
    if input_arrival.len() != aig.cis().len() {
        return Err(MapError::ArrivalCount {
            cis: aig.cis().len(),
            arrivals: input_arrival.len(),
        });
    }
    let timing = TimingManager::without_boxes(aig.cis().len(), aig.cos().len(), input_arrival);
    let input = MapInput {
        network: Network::Plain(aig),
        timing: &timing,
        wires: None,
    };
    match map_network(&input, library, params)?.mapped {
        MappedNetwork::OnInput(mapping) => Ok(mapping),
        MappedNetwork::Rebuilt { .. } => unreachable!("a plain input is mapped in place"),
    }
}

/// Port of `Gia_ManPerformMapping` (giaIf.c) for generic LUT mapping, with the checks of `Abc_CommandAbc9If`.
pub fn map_network(
    input: &MapInput<'_>,
    library: &LutLibrary,
    params: &MapLutParams,
) -> Result<MapOutcome, MapError> {
    validate(library, params)?;
    let (aig, links) = match input.network {
        Network::Plain(aig) => (aig, None),
        Network::Choices(choices) => (choices.aig(), Some(choices.links())),
    };
    let timing = input.timing;
    if timing.ci_num() != aig.cis().len() || timing.co_num() != aig.cos().len() {
        return Err(MapError::TimingShape {
            timing_cis: timing.ci_num(),
            timing_cos: timing.co_num(),
            cis: aig.cis().len(),
            cos: aig.cos().len(),
        });
    }
    if let Some(wires) = input.wires
        && (wires.vars.len() != aig.num_vars() || wires.cos.len() != aig.cos().len())
    {
        return Err(MapError::WireShape {
            vars: wires.vars.len(),
            placed_cos: wires.cos.len(),
            aig_vars: aig.num_vars(),
            cos: aig.cos().len(),
        });
    }
    let subject = Subject::build(aig, links, timing)?;
    let mut mapper = Mapper::new(&subject, input, library, params);
    let rounds = mapper.run(params);
    let mapped = match input.network {
        Network::Plain(aig) => MappedNetwork::OnInput(mapping_on_input(&mapper, aig)?),
        Network::Choices(_) => rebuild(&mapper)?,
    };
    Ok(MapOutcome {
        mapped,
        rounds,
        warnings: std::mem::take(&mut mapper.warnings),
        delay: mapper.required_glo,
        area: mapper.area_glo,
    })
}

fn validate(library: &LutLibrary, params: &MapLutParams) -> Result<(), MapError> {
    if !(1..4096).contains(&params.cuts_per_node) {
        return Err(MapError::CutsPerNode {
            cuts: params.cuts_per_node,
        });
    }
    let size = library.max_lut_size();
    if !(2..=MAX_LUT_SIZE).contains(&size) {
        return Err(MapError::LutSize { size });
    }
    if let Some(target) = params.delay_target
        && target <= 0.0
    {
        return Err(MapError::DelayTarget { target });
    }
    if params.wire_delay < 0.0 {
        return Err(MapError::WireDelay {
            wire_delay: params.wire_delay,
        });
    }
    Ok(())
}

/// Port of `If_CutRotatePins` (ifTruth.c): leaves by arrival, latest first, ties in var order.
fn rotated_leaves(mapper: &Mapper<'_>, var: Var) -> Vec<Var> {
    let mut leaves = mapper.best[var.index()].cut.leaves().to_vec();
    leaves.sort_by(|a, b| {
        let (da, db) = (mapper.arrival_at(*a, var), mapper.arrival_at(*b, var));
        db.partial_cmp(&da).expect("arrival times are not NaN")
    });
    leaves
}

fn mapped_ands<'m>(mapper: &'m Mapper<'_>) -> impl Iterator<Item = Var> + 'm {
    mapper.subject.steps.iter().filter_map(|step| match *step {
        Step::And(var) if mapper.refs[var.index()] > 0 => Some(var),
        _ => None,
    })
}

/// The LUTs of `Gia_ManFromIfLogic` (giaIf.c) expressed on the input vars, for an input without choices.
fn mapping_on_input(mapper: &Mapper<'_>, source: &Aig) -> Result<LutMapping, MapError> {
    let subject = mapper.subject;
    for (co, driver) in source.cos().iter().enumerate() {
        let driver = driver.var();
        if !source.is_and(driver) {
            continue;
        }
        let lit = subject.lit_of_source[driver.index()].expect("every input node is mapped");
        if !subject.aig.is_and(lit.var()) || subject.source[lit.var().index()] != driver {
            return Err(MapError::CoDrivenByFoldedAnd { co, driver });
        }
    }
    let luts = mapped_ands(mapper)
        .map(|var| {
            let leaves = rotated_leaves(mapper, var);
            assert!(leaves.len() > 1, "LUT at {var:?} has fewer than two leaves");
            Lut {
                root: subject.source[var.index()],
                leaves: leaves.iter().map(|l| subject.source[l.index()]).collect(),
            }
        })
        .collect();
    Ok(LutMapping { luts })
}

/// Port of `Gia_ManFromIfLogic` with `Gia_ManNodeIfToGia` (giaIf.c, `fHash = 0`) followed by
/// `Gia_ManDupNormalize`: CIs first, then each LUT's cone in mapping order, then COs.
fn rebuild(mapper: &Mapper<'_>) -> Result<MappedNetwork, MapError> {
    let subject = mapper.subject;
    let mut aig = Aig::new();
    let mut copy: Vec<Option<Lit>> = vec![None; subject.aig.num_vars()];
    copy[Var::CONST.index()] = Some(Lit::FALSE);
    for &ci in subject.aig.cis() {
        copy[ci.index()] = Some(aig.add_ci());
    }
    let mut memo: Vec<Memo> = vec![Memo::Unset; subject.aig.num_vars()];
    let mut touched = Vec::new();
    let mut luts = Vec::new();
    for var in mapped_ands(mapper) {
        let leaves = rotated_leaves(mapper, var);
        assert!(
            leaves.len() > 1,
            "Gia_ManNodeIfToGia: LUT at {var:?} has fewer than two leaves"
        );
        let leaf_lits: Vec<Lit> = leaves
            .iter()
            .map(|l| copy[l.index()].expect("leaves are built before their LUT"))
            .collect();
        for (&leaf, &lit) in leaves.iter().zip(&leaf_lits) {
            memo[leaf.index()] = Memo::Lit(lit);
            touched.push(leaf);
        }
        let result = node_to_gia(subject, &mut aig, var, &mut memo, &mut touched);
        for v in touched.drain(..) {
            memo[v.index()] = Memo::Unset;
        }
        let Memo::Lit(lit) = result else {
            return Err(MapError::LocalAig {
                node: subject.source[var.index()],
            });
        };
        copy[var.index()] = Some(lit);
        luts.push(Lut {
            root: lit.var(),
            leaves: leaf_lits.iter().map(|l| l.var()).collect(),
        });
    }
    for co in subject.aig.cos() {
        let base = copy[co.var().index()].expect("CO drivers are mapped");
        aig.add_co(if co.is_complemented() { !base } else { base });
    }
    Ok(MappedNetwork::Rebuilt {
        aig,
        mapping: LutMapping { luts },
    })
}

/// `If_CutDataInt` during `Gia_ManNodeIfToGia`: 0, `~0`, or a literal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Memo {
    Unset,
    Failed,
    Lit(Lit),
}

/// Port of `Gia_ManNodeIfToGia_rec` (giaIf.c): the first class member whose fanins resolve.
fn node_to_gia(
    subject: &Subject,
    aig: &mut Aig,
    var: Var,
    memo: &mut [Memo],
    touched: &mut Vec<Var>,
) -> Memo {
    if memo[var.index()] != Memo::Unset {
        return memo[var.index()];
    }
    touched.push(var);
    memo[var.index()] = Memo::Failed;
    if !subject.aig.is_and(var) {
        return Memo::Failed;
    }
    let mut member = Some(var);
    while let Some(m) = member {
        member = subject.equiv[m.index()];
        let Node::And { fanin0, fanin1 } = subject.aig.node(m) else {
            unreachable!("choice members are ANDs");
        };
        let Memo::Lit(lit0) = node_to_gia(subject, aig, fanin0.var(), memo, touched) else {
            continue;
        };
        let Memo::Lit(lit1) = node_to_gia(subject, aig, fanin1.var(), memo, touched) else {
            continue;
        };
        let a = if fanin0.is_complemented() {
            !lit0
        } else {
            lit0
        };
        let b = if fanin1.is_complemented() {
            !lit1
        } else {
            lit1
        };
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let mut lit = aig.add_and(lo, hi);
        if subject.phase[m.index()] != subject.phase[var.index()] {
            lit = !lit;
        }
        memo[var.index()] = Memo::Lit(lit);
        break;
    }
    memo[var.index()]
}
