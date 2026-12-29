//! Executes [`Command`]s against one design, LUT library and mapping.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use thiserror::Error;

use crate::aig::Aig;
use crate::aig::choice::{ChoiceAig, ChoiceError};
use crate::aig::strash::{strash_and_cleanup, strash_and_cleanup_with_copies};
use crate::design::{Design, DesignError, ObjIdMap};
use crate::io::{AigerError, BoxLibrary, LibraryError, LutLibrary, read_xaig, write_mapped_aiger};
use crate::map::{
    LutMapping, MapError, MapInput, MappedNetwork, MappingError, Network, TimingManager,
    map_network,
};
use crate::opt::dar::{DarError, Dc2Params, DchSnapshotParams, choice_miter, dc2, dch_snapshots};
use crate::opt::sfm::{MfsError, MfsOutput, mfs};
use crate::opt::sweep::{SweepError, sweep};
use crate::proof::dch::{self, DchError};
use crate::proof::scorr::{ScorrError, ScorrOutcome, scorr};
use crate::proof::verify::{Spec, VerifyError, VerifyParams, verify_with_boxes};
use crate::sat::BatSat;
use crate::script::command::Command;

#[derive(Error, Debug)]
pub enum SessionError {
    #[error("{}: {source}", path.display())]
    Aiger {
        path: PathBuf,
        #[source]
        source: AigerError,
    },
    #[error("{}: {source}", path.display())]
    Library {
        path: PathBuf,
        #[source]
        source: LibraryError,
    },
    /// ABC prints the message and keeps the design.
    #[error("&scorr failed: {0}")]
    Scorr(#[from] ScorrError),
    #[error("&sweep failed: {0}")]
    Sweep(#[from] SweepError),
    #[error("&mfs failed: {0}")]
    Mfs(#[from] MfsError),
    #[error("&dc2 failed: {0}")]
    Dc2(#[source] DarError),
    #[error("&dch synthesis failed: {0}")]
    DchSynthesis(#[source] DarError),
    #[error("&dch failed: {0}")]
    Dch(#[from] DchError),
    #[error(
        "&dch: Gia_ManTestChoices failed ({0}); ABC keeps the input AIG without a timing manager and keeps choices &if cannot map with one. Run the script without &dch"
    )]
    DchUnmappableChoices(#[source] DchError),
    #[error("&dch produced a choice network &if rejects: {0}")]
    Choices(#[from] ChoiceError),
    #[error("the new AIG does not fit the design: {0}")]
    Design(#[from] DesignError),
    #[error("LUT mapping failed: {0}")]
    Map(#[from] MapError),
    #[error("the mapping is invalid and was not written: {0}")]
    Mapping(#[from] MappingError),
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot write command output: {0}")]
    Output(#[source] std::io::Error),
    #[error(
        "{}: strashing removes {ands} ANDs and the file carries an `m` mapping that refers to them; write the input strashed",
        path.display()
    )]
    MappedInputNotStrashed { path: PathBuf, ands: usize },
    #[error(
        "{}: strashing removes {ands} ANDs and the file carries a `y` object ID mapping indexed by them; write the input strashed",
        path.display()
    )]
    ObjIdMapInputNotStrashed { path: PathBuf, ands: usize },
    #[error("&verify failed: {0}")]
    Verify(#[from] VerifyError),
    #[error("no design is loaded; run `&read <file>` first")]
    NoDesign,
    #[error("no LUT library is loaded; run `read_lut <file>` first")]
    NoLutLibrary,
    #[error("no LUT mapping exists; run `&if` first")]
    NoMapping,
    /// Abc_CommandAbc9If: "Design has boxes but box library is not entered."
    #[error("the design has boxes but no box library is loaded; run `read_box <file>` first")]
    NoBoxLibrary,
}

pub struct Session {
    start: Instant,
    lut_library: Option<LutLibrary>,
    box_library: Option<BoxLibrary>,
    design: Option<Design>,
    /// Choice links over `design`'s AIG after `&dch` (GIA `pSibls`); any command that replaces
    /// the AIG drops them.
    choices: Option<ChoiceAig>,
    mapping: Option<LutMapping>,
    spec_path: Option<PathBuf>,
    obj_id_map: Option<ObjIdMap>,
    written: Vec<PathBuf>,
}

impl Default for Session {
    fn default() -> Self {
        Session::new()
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, SessionError> {
    std::fs::read(path).map_err(|source| SessionError::Io {
        path: path.to_owned(),
        source,
    })
}

fn read_text(path: &Path) -> Result<String, SessionError> {
    std::fs::read_to_string(path).map_err(|source| SessionError::Io {
        path: path.to_owned(),
        source,
    })
}

impl Session {
    pub fn new() -> Session {
        Session {
            start: Instant::now(),
            lut_library: None,
            box_library: None,
            design: None,
            choices: None,
            mapping: None,
            spec_path: None,
            obj_id_map: None,
            written: Vec::new(),
        }
    }

    fn design(&self) -> Result<&Design, SessionError> {
        self.design.as_ref().ok_or(SessionError::NoDesign)
    }

    /// Abc_FrameUpdateGia with Gia_ManTransferTiming: the new AIG replaces the old one, and with
    /// it the choices and the mapping.
    fn update_aig(&mut self, aig: Aig) -> Result<(), SessionError> {
        let design = self.design()?.with_aig(aig)?;
        self.design = Some(design);
        self.choices = None;
        self.mapping = None;
        self.obj_id_map = None;
        Ok(())
    }

    /// Files written so far, so a failed run can remove them.
    pub fn written_files(&self) -> &[PathBuf] {
        &self.written
    }

    pub fn box_library(&self) -> Option<&BoxLibrary> {
        self.box_library.as_ref()
    }

    pub fn run(&mut self, command: &Command, out: &mut dyn Write) -> Result<(), SessionError> {
        match command {
            Command::Echo(text) => writeln!(out, "{text}").map_err(SessionError::Output),
            Command::Time => writeln!(
                out,
                "elapse: {:.2} seconds",
                self.start.elapsed().as_secs_f64()
            )
            .map_err(SessionError::Output),
            Command::ReadLut(path) => {
                let library = LutLibrary::parse(&read_text(path)?).map_err(|source| {
                    SessionError::Library {
                        path: path.clone(),
                        source,
                    }
                })?;
                self.lut_library = Some(library);
                Ok(())
            }
            Command::ReadBox(path) => {
                let library = BoxLibrary::parse(&read_text(path)?).map_err(|source| {
                    SessionError::Library {
                        path: path.clone(),
                        source,
                    }
                })?;
                self.box_library = Some(library);
                Ok(())
            }
            Command::ReadXaig(path) => {
                let xaig =
                    read_xaig(&read_file(path)?, self.box_library.as_ref()).map_err(|source| {
                        SessionError::Aiger {
                            path: path.clone(),
                            source,
                        }
                    })?;
                if xaig.design.timing().is_some() && self.box_library.is_none() {
                    writeln!(
                        out,
                        "Warning: Creating unit-delay box delay tables because box library is not available."
                    )
                    .map_err(SessionError::Output)?;
                }
                let mut design = xaig.design;
                // ABC's reader strashes and cleans up, which also folds constant fanins that
                // Yosys's LUT reader cannot evaluate.
                let hashed = strash_and_cleanup(design.aig());
                if hashed.num_ands() != design.aig().num_ands() {
                    let ands = design.aig().num_ands() - hashed.num_ands();
                    if xaig.mapping.is_some() {
                        return Err(SessionError::MappedInputNotStrashed {
                            path: path.clone(),
                            ands,
                        });
                    }
                    if xaig.obj_id_map.is_some() {
                        return Err(SessionError::ObjIdMapInputNotStrashed {
                            path: path.clone(),
                            ands,
                        });
                    }
                    design = design
                        .with_aig(hashed)
                        .expect("strashing keeps the CIs and COs");
                }
                self.mapping = xaig.mapping;
                self.obj_id_map = xaig.obj_id_map;
                self.choices = None;
                self.design = Some(design);
                self.spec_path = Some(path.clone());
                Ok(())
            }
            Command::PrintStats { mapping: false } => {
                // Gia_ManPrintStats (giaMan.c) without levels and memory.
                let design = self.design()?;
                let aig = design.aig();
                let flops = design.reg_box_num();
                let (pis, pos) = match design.timing() {
                    Some(tim) => (tim.pi_num() - flops, tim.po_num() - flops),
                    None => (aig.cis().len(), aig.cos().len()),
                };
                write!(out, "i/o = {pis}/{pos}").map_err(SessionError::Output)?;
                if flops > 0 {
                    write!(out, " boxff = {flops}({})", design.clock_domain_num())
                        .map_err(SessionError::Output)?;
                }
                write!(out, " and = {}", aig.num_ands()).map_err(SessionError::Output)?;
                if let Some(choices) = &self.choices {
                    // Gia_ManChoiceNum: the nodes with a choice successor.
                    let heads = aig.and_vars().filter(|&v| choices.next(v).is_some());
                    write!(out, " ch = {}", heads.count()).map_err(SessionError::Output)?;
                }
                if let Some(tim) = design.timing() {
                    // Gia_ManNonRegBoxNum and Gia_ManBlackBoxNum.
                    write!(
                        out,
                        " box = {} bb = {}",
                        tim.box_num() - flops,
                        tim.black_box_num()
                    )
                    .map_err(SessionError::Output)?;
                }
                writeln!(out).map_err(SessionError::Output)
            }
            Command::PrintStats { mapping: true } => {
                let aig = self.design()?.aig();
                let mapping = self.mapping.as_ref().ok_or(SessionError::NoMapping)?;
                let stats = mapping.stats(aig);
                writeln!(
                    out,
                    "Mapping (K={}) : lut = {} edge = {} lev = {}",
                    mapping.max_leaves(),
                    stats.lut_count,
                    stats.edge_count,
                    stats.levels
                )
                .map_err(SessionError::Output)
            }
            Command::Scorr(params) => match scorr(self.design()?, params)? {
                // ABC returns before Abc_FrameUpdateGia, so the mapping and choices stay.
                ScorrOutcome::Combinational => {
                    writeln!(out, "Warning: The network is combinational.")
                        .map_err(SessionError::Output)
                }
                ScorrOutcome::Swept(swept) => {
                    self.design = Some(*swept);
                    self.choices = None;
                    self.mapping = None;
                    self.obj_id_map = None;
                    Ok(())
                }
            },
            Command::Sweep(params) => {
                let design = self.design()?;
                self.design = Some(sweep(design, params, BatSat::default)?);
                // Abc_FrameUpdateGia replaces the AIG and with it the choices and the mapping.
                self.choices = None;
                self.mapping = None;
                self.obj_id_map = None;
                Ok(())
            }
            Command::Dc2 { update_level } => {
                let design = self.design()?;
                let params = Dc2Params {
                    update_level: *update_level,
                    ci_levels: dc2_ci_levels(design)?,
                };
                let aig = dc2(design.aig(), &params).map_err(SessionError::Dc2)?;
                self.update_aig(aig)
            }
            Command::Dch {
                light_synthesis,
                params,
            } => self.run_dch(*light_synthesis, params),
            Command::MapLuts(params) => {
                let design = self.design()?;
                let library = self
                    .lut_library
                    .as_ref()
                    .ok_or(SessionError::NoLutLibrary)?;
                // Gia_ManPerformMapping maps through the boxes when the timing manager has any.
                let boxed = design.timing().filter(|tim| tim.box_num() > 0);
                if boxed.is_some() && self.box_library.is_none() {
                    return Err(SessionError::NoBoxLibrary);
                }
                let unboxed;
                let timing = match boxed {
                    Some(tim) => tim,
                    None => {
                        let aig = design.aig();
                        unboxed = TimingManager::without_boxes(
                            aig.cis().len(),
                            aig.cos().len(),
                            &design.ci_arrivals(),
                        );
                        &unboxed
                    }
                };
                let network = match &self.choices {
                    Some(choices) => Network::Choices(choices),
                    None => Network::Plain(design.aig()),
                };
                let input = MapInput {
                    network,
                    timing,
                    wires: None,
                };
                match map_network(&input, library, params)?.mapped {
                    MappedNetwork::OnInput(mapping) => self.mapping = Some(mapping),
                    // Gia_ManFromIfLogic returns a new GIA that Abc_FrameUpdateGia installs.
                    MappedNetwork::Rebuilt { aig, mapping } => {
                        self.update_aig(aig)?;
                        self.mapping = Some(mapping);
                    }
                }
                Ok(())
            }
            Command::Mfs(params) => {
                let design = self.design()?;
                let mapping = self.mapping.as_ref().ok_or(SessionError::NoMapping)?;
                let MfsOutput {
                    design,
                    mapping,
                    changed_nodes,
                } = match mfs(design, mapping, params, BatSat::default) {
                    Err(MfsError::Rejected(rejection)) => {
                        return writeln!(
                            out,
                            "{rejection}\nError: Abc_FrameUpdateGia(): Transformation has failed."
                        )
                        .map_err(SessionError::Output);
                    }
                    result => result?,
                };
                if changed_nodes == 0 && design.timing().is_some() {
                    writeln!(out, "The network is not changed by \"&mfs\".")
                        .map_err(SessionError::Output)?;
                }
                // Abc_FrameUpdateGia installs the result in both cases; its mapping comes along.
                self.design = Some(design);
                self.choices = None;
                self.mapping = Some(mapping);
                self.obj_id_map = None;
                Ok(())
            }
            Command::WriteAiger(path) => {
                let design = self.design()?;
                let mapping = self.mapping.as_ref().ok_or(SessionError::NoMapping)?;
                let library = self
                    .lut_library
                    .as_ref()
                    .ok_or(SessionError::NoLutLibrary)?;
                mapping.validate(design.aig(), library.max_lut_size())?;
                let bytes = write_mapped_aiger(design, mapping, self.obj_id_map.as_ref());
                let io_error = |source| SessionError::Io {
                    path: path.clone(),
                    source,
                };
                let parent = match path.parent() {
                    Some(dir) if !dir.as_os_str().is_empty() => dir,
                    _ => Path::new("."),
                };
                let mut file = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
                file.write_all(&bytes).map_err(io_error)?;
                file.persist(path).map_err(|e| io_error(e.error))?;
                self.written.push(path.clone());
                Ok(())
            }
            Command::Verify { params, spec } => self.run_verify(params, spec.as_deref(), out),
        }
    }

    /// Port of Abc_CommandAbc9Verify (abcCec.c) after option parsing.
    fn run_verify(
        &mut self,
        params: &VerifyParams,
        spec_file: Option<&Path>,
        out: &mut dyn Write,
    ) -> Result<(), SessionError> {
        let design = self.design()?;
        if let Some(path) = spec_file {
            writeln!(out, "Taking spec from file \"{}\".", path.display())
                .map_err(SessionError::Output)?;
        }
        let path = spec_file
            .or(self.spec_path.as_deref())
            .expect("a loaded design has the path it was read from");
        let spec = self.read_spec(path)?;
        let obj_id_map = verify_with_boxes(design, &spec, params)?;
        writeln!(out, "Networks are equivalent.").map_err(SessionError::Output)?;
        if obj_id_map.is_some() {
            self.obj_id_map = obj_id_map;
        }
        Ok(())
    }

    fn read_spec(&self, path: &Path) -> Result<Spec, SessionError> {
        let xaig = read_xaig(&read_file(path)?, self.box_library.as_ref()).map_err(|source| {
            SessionError::Aiger {
                path: path.to_owned(),
                source,
            }
        })?;
        let (hashed, copies) = strash_and_cleanup_with_copies(xaig.design.aig());
        let file_copies = xaig
            .file_lits
            .iter()
            .map(|lit| copies[lit.var().index()].map(|copy| copy.not_cond(lit.is_complemented())))
            .collect();
        let design = xaig
            .design
            .with_aig(hashed)
            .expect("strashing keeps the CIs and COs");
        Ok(Spec {
            design,
            file_copies,
        })
    }

    /// Port of Gia_ManPerformDch (giaAig.c) as Abc_CommandAbc9Dch runs it without `-e`.
    fn run_dch(
        &mut self,
        light_synthesis: bool,
        params: &dch::DchParams,
    ) -> Result<(), SessionError> {
        let design = self.design()?;
        let snapshots = dch_snapshots(design.aig(), &DchSnapshotParams { light_synthesis })
            .map_err(SessionError::DchSynthesis)?;
        let miter = choice_miter(&snapshots);
        match dch::compute_choices(&miter, snapshots.len(), params, BatSat::default) {
            Ok(choices) => {
                self.update_aig(choices.aig().clone())?;
                self.choices = Some(choices);
                Ok(())
            }
            Err(error @ DchError::ChoiceMemberHasFanout { .. }) => {
                Err(SessionError::DchUnmappableChoices(error))
            }
            Err(DchError::Choices(error)) => Err(SessionError::Choices(error)),
            Err(error) => Err(error.into()),
        }
    }
}

/// CI levels that Gia_ManCompress2 passes to Gia_ManToAig: Gia_ManLevelWithBoxes (giaTim.c) when
/// a timing manager exists, with `nAnd2Delay = 1` because the reader does not accept the `d`
/// section.
fn dc2_ci_levels(design: &Design) -> Result<Option<Vec<u32>>, SessionError> {
    if design.timing().is_none() {
        return Ok(None);
    }
    let levels = design.level_with_boxes()?;
    Ok(Some(
        design
            .aig()
            .cis()
            .iter()
            .map(|ci| levels[ci.index()])
            .collect(),
    ))
}
