//! Runs `yosys-abc` and abc-rust on the fixtures and prints Markdown QoR tables. QoR is reported,
//! never asserted; only invalid mappings fail the run.
//!
//! The default mode maps every `<design>_k<K>` fixture with the same `&if` script. `full-flow`
//! runs the Yosys abc9 script `&scorr; &sweep; &dc2; &dch -f -r; &if; &mfs` on every fixture and
//! reports the counts after each pass, so a difference is attributed to the pass that caused it.
//!
//! abc-rust runs in-process through `run_script`, the entry point of the `abc-rust` binary,
//! because `cargo run --bin qor-report` does not rebuild a sibling `abc-rust` executable.

mod fixture;
mod full_flow;
mod phase1;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use abc_rust::io::{AigerError, LibraryError};
use abc_rust::map::MappingError;
use abc_rust::script::RunError;
use clap::{Parser, Subcommand};
use thiserror::Error;

use full_flow::FlowProblem;

#[derive(Parser, Debug)]
#[command(name = "qor-report", about = "Compare abc-rust QoR against ABC")]
struct Cli {
    /// Directory holding `<design>_k<K>/` and `<design>_xilinx/` fixture directories.
    #[arg(long)]
    fixtures: PathBuf,
    /// Path to the reference `yosys-abc` binary.
    #[arg(long)]
    abc: PathBuf,
    /// Without a mode, maps the `<design>_k<K>` fixtures with `&if` alone.
    #[command(subcommand)]
    mode: Option<Mode>,
}

#[derive(Subcommand, Debug)]
enum Mode {
    /// Run `&scorr; &sweep; &dc2; &dch -f -r; &if; &mfs` and report the counts after each pass.
    FullFlow {
        /// ABC binary that is the `&mfs` reference on fixtures without boxes, where yosys-abc
        /// 0.68 skips `&mfs`.
        #[arg(long)]
        mfs_abc: PathBuf,
    },
}

#[derive(Error, Debug)]
enum ReportError {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("abc-rust failed on {fixture}: {source}")]
    AbcRustFailed {
        fixture: String,
        #[source]
        source: Box<RunError>,
    },
    #[error("fixture directory name `{name}` is neither `<design>_k<K>` nor `<design>_xilinx`")]
    FixtureName { name: String },
    #[error("{} has {found} `&if` commands; expected one", path.display())]
    IfCommand { path: PathBuf, found: usize },
    #[error("{tool} failed on {fixture} with {status}:\n{log}")]
    ToolFailed {
        tool: &'static str,
        fixture: String,
        status: std::process::ExitStatus,
        log: String,
    },
    #[error("{tool} output on {fixture}: {problem}")]
    FlowOutput {
        tool: &'static str,
        fixture: String,
        #[source]
        problem: FlowProblem,
    },
    #[error("sha256sum gave no digest for {}:\n{output}", path.display())]
    Digest { path: PathBuf, output: String },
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
    #[error("{} has no `m` mapping section", path.display())]
    MissingMapping { path: PathBuf },
    #[error("{tool} wrote an invalid mapping to {}: {source}", path.display())]
    InvalidMapping {
        tool: &'static str,
        path: PathBuf,
        #[source]
        source: MappingError,
    },
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> ReportError + '_ {
    move |source| ReportError::Io {
        path: path.to_owned(),
        source,
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.mode {
        None => phase1::report(&cli),
        Some(Mode::FullFlow { mfs_abc }) => full_flow::report(&cli, mfs_abc),
    };
    match result {
        Ok(table) => {
            print!("{table}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
