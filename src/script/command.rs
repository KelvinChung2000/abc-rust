//! Typed commands that a [`crate::script::Session`] executes.

use std::path::PathBuf;

use crate::map::MapLutParams;
use crate::opt::sfm::MfsParams;
use crate::proof::dch::DchParams;
use crate::proof::scorr::CorrParams;
use crate::proof::verify::VerifyParams;

#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    Echo(String),
    /// Prints the time elapsed since the session started.
    Time,
    ReadLut(PathBuf),
    ReadBox(PathBuf),
    ReadXaig(PathBuf),
    /// `mapping: false` prints AIG sizes (`&ps`), `true` the LUT mapping (`&ps -l`).
    PrintStats {
        mapping: bool,
    },
    /// `&sweep`: merges SAT-proved equivalent nodes.
    Sweep(DchParams),
    /// `&dc2`: Dar_ManCompress2 rewriting; `update_level` is cleared by `-l`.
    Dc2 {
        update_level: bool,
    },
    /// `&dch`: structural choices; `light_synthesis` is `-f`, the rest of `params` the other
    /// Dch_Pars_t options.
    Dch {
        light_synthesis: bool,
        params: DchParams,
    },
    /// `&scorr`: signal correspondence over the flop boxes.
    Scorr(CorrParams),
    MapLuts(MapLutParams),
    /// `&mfs`: SAT-based resubstitution of the LUT mapping.
    Mfs(MfsParams),
    WriteAiger(PathBuf),
    /// `&verify`: equivalence with `spec`, or with the file `&read` loaded when it is `None`.
    Verify {
        params: VerifyParams,
        spec: Option<PathBuf>,
    },
}
