//! Runs `yosys-abc` and abc-rust on every fixture with the same `&if` script and prints a
//! Markdown QoR table. QoR is reported, never asserted; only invalid mappings fail the run.
//!
//! abc-rust runs in-process through [`run_script`], the entry point of the `abc-rust` binary,
//! because `cargo run --bin qor-report` does not rebuild a sibling `abc-rust` executable.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use abc_rust::io::{AigerError, LibraryError, LutLibrary, read_xaig};
use abc_rust::map::{MappingError, MappingStats};
use abc_rust::script::{RunError, run_script};
use clap::Parser;
use thiserror::Error;

#[derive(Parser, Debug)]
#[command(
    name = "qor-report",
    about = "Compare abc-rust LUT mapping QoR against yosys-abc"
)]
struct Cli {
    /// Directory holding `<design>_k<K>/` fixture directories.
    #[arg(long)]
    fixtures: PathBuf,
    /// Path to the reference `yosys-abc` binary.
    #[arg(long)]
    abc: PathBuf,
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
    #[error("fixture directory name `{name}` is not `<design>_k<K>`")]
    FixtureName { name: String },
    #[error("{tool} failed on {fixture} with {status}:\n{log}")]
    ToolFailed {
        tool: &'static str,
        fixture: String,
        status: std::process::ExitStatus,
        log: String,
    },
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

struct Fixture {
    design: String,
    k: usize,
    dir: PathBuf,
}

struct Run {
    stats: MappingStats,
    seconds: f64,
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> ReportError + '_ {
    move |source| ReportError::Io {
        path: path.to_owned(),
        source,
    }
}

fn fixtures(root: &Path) -> Result<Vec<Fixture>, ReportError> {
    let root = root.canonicalize().map_err(io_error(root))?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&root).map_err(io_error(&root))? {
        let entry = entry.map_err(io_error(&root))?;
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let (design, k) = name
            .rsplit_once("_k")
            .and_then(|(d, k)| Some((d.to_owned(), k.parse::<usize>().ok()?)))
            .ok_or_else(|| ReportError::FixtureName { name: name.clone() })?;
        out.push(Fixture {
            design,
            k,
            dir: entry.path(),
        });
    }
    out.sort_by(|a, b| a.design.cmp(&b.design).then(a.k.cmp(&b.k)));
    Ok(out)
}

enum Tool<'a> {
    YosysAbc(&'a Path),
    AbcRust,
}

impl Tool<'_> {
    fn name(&self) -> &'static str {
        match self {
            Tool::YosysAbc(_) => "yosys-abc",
            Tool::AbcRust => "abc-rust",
        }
    }
}

fn run_tool(tool: Tool, fixture: &Fixture, library: &LutLibrary) -> Result<Run, ReportError> {
    let name = tool.name();
    let scratch = tempfile::tempdir().map_err(io_error(Path::new("temporary directory")))?;
    let output = scratch.path().join(format!("{name}.aig"));
    let script = format!(
        "read_lut {dir}/lutdefs.txt; read_box {dir}/input.box; &read {dir}/input.xaig; &ps; &if -v; &ps -l; &write -n {out}\n",
        dir = fixture.dir.display(),
        out = output.display(),
    );
    let script_path = scratch.path().join(format!("{name}.script"));
    std::fs::write(&script_path, &script).map_err(io_error(&script_path))?;

    let start = Instant::now();
    match tool {
        Tool::YosysAbc(exe) => {
            let result = Command::new(exe)
                .arg("-s")
                .arg("-f")
                .arg(&script_path)
                .current_dir(scratch.path())
                .output()
                .map_err(io_error(exe))?;
            if !result.status.success() {
                return Err(ReportError::ToolFailed {
                    tool: name,
                    fixture: fixture.dir.display().to_string(),
                    status: result.status,
                    log: format!(
                        "{}{}",
                        String::from_utf8_lossy(&result.stdout),
                        String::from_utf8_lossy(&result.stderr)
                    ),
                });
            }
        }
        Tool::AbcRust => {
            run_script(&script, &mut std::io::sink()).map_err(|source| {
                ReportError::AbcRustFailed {
                    fixture: fixture.dir.display().to_string(),
                    source: Box::new(source),
                }
            })?;
        }
    }
    let seconds = start.elapsed().as_secs_f64();

    let bytes = std::fs::read(&output).map_err(io_error(&output))?;
    let xaig = read_xaig(&bytes, None).map_err(|source| ReportError::Aiger {
        path: output.clone(),
        source,
    })?;
    let mapping = xaig.mapping.ok_or_else(|| ReportError::MissingMapping {
        path: output.clone(),
    })?;
    mapping
        .validate(xaig.design.aig(), library.max_lut_size())
        .map_err(|source| ReportError::InvalidMapping {
            tool: name,
            path: output.clone(),
            source,
        })?;
    Ok(Run {
        stats: mapping.stats(xaig.design.aig()),
        seconds,
    })
}

fn report(cli: &Cli) -> Result<String, ReportError> {
    let mut table = String::from(
        "| Design | K | ABC LUTs | ABC levels | ABC edges | ABC s | abc-rust LUTs | abc-rust levels | abc-rust edges | abc-rust s | LUT ratio |\n\
         |---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for fixture in fixtures(&cli.fixtures)? {
        let lut_path = fixture.dir.join("lutdefs.txt");
        let text = std::fs::read_to_string(&lut_path).map_err(io_error(&lut_path))?;
        let library = LutLibrary::parse(&text).map_err(|source| ReportError::Library {
            path: lut_path.clone(),
            source,
        })?;
        let abc = run_tool(Tool::YosysAbc(&cli.abc), &fixture, &library)?;
        let ours = run_tool(Tool::AbcRust, &fixture, &library)?;
        table.push_str(&format!(
            "| {} | {} | {} | {} | {} | {:.3} | {} | {} | {} | {:.3} | {:.3} |\n",
            fixture.design,
            fixture.k,
            abc.stats.lut_count,
            abc.stats.levels,
            abc.stats.edge_count,
            abc.seconds,
            ours.stats.lut_count,
            ours.stats.levels,
            ours.stats.edge_count,
            ours.seconds,
            ours.stats.lut_count as f64 / abc.stats.lut_count as f64,
        ));
    }
    Ok(table)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match report(&cli) {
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
