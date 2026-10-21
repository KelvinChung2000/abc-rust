//! Runs `yosys-abc` and abc-rust on the fixtures and prints Markdown QoR tables. QoR is reported,
//! never asserted; only invalid mappings fail the run.
//!
//! The default mode maps every `<design>_k<K>` fixture with the same `&if` script. `full-flow`
//! runs the Yosys abc9 script `&scorr; &sweep; &dc2; &dch -f -r; &if; &mfs` on every fixture and
//! reports the counts after each pass, so a difference is attributed to the pass that caused it.
//!
//! abc-rust runs in-process through [`run_script`], the entry point of the `abc-rust` binary,
//! because `cargo run --bin qor-report` does not rebuild a sibling `abc-rust` executable.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use abc_rust::io::{AigerError, LibraryError, LutLibrary, read_xaig};
use abc_rust::map::{MappingError, MappingStats};
use abc_rust::script::{RunError, run_script};
use clap::{Parser, Subcommand};
use thiserror::Error;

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

#[derive(Error, Debug)]
enum FlowProblem {
    #[error("unknown pass marker `{0}`")]
    UnknownMarker(String),
    #[error("pass markers {found:?} are not {expected:?}")]
    PassOrder {
        found: Vec<Pass>,
        expected: [Pass; Pass::ALL.len()],
    },
    #[error("no `{key} =` count after {pass:?}")]
    MissingCount { pass: Pass, key: &'static str },
}

enum FixtureKind {
    /// `abc9 -lut <K>`, with `lutdefs.txt`.
    Lut { design: String, k: usize },
    /// `synth_xilinx -abc9 -dff`, with `input.lut`, boxes and flop boxes.
    Xilinx,
}

struct Fixture {
    name: String,
    kind: FixtureKind,
    dir: PathBuf,
}

impl Fixture {
    fn lut_library(&self) -> PathBuf {
        self.dir.join(match self.kind {
            FixtureKind::Lut { .. } => "lutdefs.txt",
            FixtureKind::Xilinx => "input.lut",
        })
    }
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

/// The `<design>_k<K>` fixtures sorted by design and K, then the `<design>_xilinx` fixtures.
fn fixtures(root: &Path) -> Result<Vec<Fixture>, ReportError> {
    let root = root.canonicalize().map_err(io_error(root))?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&root).map_err(io_error(&root))? {
        let entry = entry.map_err(io_error(&root))?;
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let lut = name
            .rsplit_once("_k")
            .and_then(|(d, k)| Some((d.to_owned(), k.parse::<usize>().ok()?)));
        let kind = match lut {
            Some((design, k)) => FixtureKind::Lut { design, k },
            None if name.ends_with("_xilinx") => FixtureKind::Xilinx,
            None => return Err(ReportError::FixtureName { name }),
        };
        out.push(Fixture {
            name,
            kind,
            dir: entry.path(),
        });
    }
    out.sort_by(|a, b| match (&a.kind, &b.kind) {
        (FixtureKind::Lut { design: da, k: ka }, FixtureKind::Lut { design: db, k: kb }) => {
            da.cmp(db).then(ka.cmp(kb))
        }
        (FixtureKind::Lut { .. }, FixtureKind::Xilinx) => std::cmp::Ordering::Less,
        (FixtureKind::Xilinx, FixtureKind::Lut { .. }) => std::cmp::Ordering::Greater,
        (FixtureKind::Xilinx, FixtureKind::Xilinx) => a.name.cmp(&b.name),
    });
    Ok(out)
}

enum Tool<'a> {
    YosysAbc(&'a Path),
    /// The `&mfs` reference on fixtures without boxes.
    MfsAbc(&'a Path),
    AbcRust,
}

impl Tool<'_> {
    fn name(&self) -> &'static str {
        match self {
            Tool::YosysAbc(_) => "yosys-abc",
            Tool::MfsAbc(_) => "mfs-abc",
            Tool::AbcRust => "abc-rust",
        }
    }
}

/// Runs `script` in `scratch` and returns the tool's output and its wall-clock seconds.
fn execute(
    tool: &Tool,
    fixture: &Fixture,
    script: &str,
    scratch: &Path,
) -> Result<(String, f64), ReportError> {
    let name = tool.name();
    let script_path = scratch.join(format!("{name}.script"));
    std::fs::write(&script_path, script).map_err(io_error(&script_path))?;

    let start = Instant::now();
    match tool {
        Tool::YosysAbc(exe) | Tool::MfsAbc(exe) => {
            let result = Command::new(exe)
                .arg("-s")
                .arg("-f")
                .arg(&script_path)
                .current_dir(scratch)
                .output()
                .map_err(io_error(exe))?;
            let seconds = start.elapsed().as_secs_f64();
            let log = format!(
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            if !result.status.success() {
                return Err(ReportError::ToolFailed {
                    tool: name,
                    fixture: fixture.dir.display().to_string(),
                    status: result.status,
                    log,
                });
            }
            Ok((log, seconds))
        }
        Tool::AbcRust => {
            let mut log = Vec::new();
            run_script(script, &mut log).map_err(|source| ReportError::AbcRustFailed {
                fixture: fixture.dir.display().to_string(),
                source: Box::new(source),
            })?;
            let seconds = start.elapsed().as_secs_f64();
            Ok((String::from_utf8_lossy(&log).into_owned(), seconds))
        }
    }
}

/// Reads the mapping `tool` wrote to `output`, validates it and returns its stats.
fn written_stats(
    tool: &'static str,
    output: &Path,
    library: &LutLibrary,
) -> Result<MappingStats, ReportError> {
    let bytes = std::fs::read(output).map_err(io_error(output))?;
    let xaig = read_xaig(&bytes, None).map_err(|source| ReportError::Aiger {
        path: output.to_owned(),
        source,
    })?;
    let mapping = xaig.mapping.ok_or_else(|| ReportError::MissingMapping {
        path: output.to_owned(),
    })?;
    mapping
        .validate(xaig.design.aig(), library.max_lut_size())
        .map_err(|source| ReportError::InvalidMapping {
            tool,
            path: output.to_owned(),
            source,
        })?;
    Ok(mapping.stats(xaig.design.aig()))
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
    let (_, seconds) = execute(&tool, fixture, &script, scratch.path())?;
    Ok(Run {
        stats: written_stats(name, &output, library)?,
        seconds,
    })
}

fn read_lut_library(path: &Path) -> Result<LutLibrary, ReportError> {
    let text = std::fs::read_to_string(path).map_err(io_error(path))?;
    LutLibrary::parse(&text).map_err(|source| ReportError::Library {
        path: path.to_owned(),
        source,
    })
}

fn report(cli: &Cli) -> Result<String, ReportError> {
    let mut table = String::from(
        "| Design | K | ABC LUTs | ABC levels | ABC edges | ABC s | abc-rust LUTs | abc-rust levels | abc-rust edges | abc-rust s | LUT ratio |\n\
         |---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for fixture in fixtures(&cli.fixtures)? {
        let FixtureKind::Lut { design, k } = &fixture.kind else {
            continue;
        };
        let library = read_lut_library(&fixture.dir.join("lutdefs.txt"))?;
        let abc = run_tool(Tool::YosysAbc(&cli.abc), &fixture, &library)?;
        let ours = run_tool(Tool::AbcRust, &fixture, &library)?;
        table.push_str(&format!(
            "| {} | {} | {} | {} | {} | {:.3} | {} | {} | {} | {:.3} | {:.3} |\n",
            design,
            k,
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

/// Echoed after each pass so that its `&ps` lines can be told apart in the output.
const PASS_MARKER: &str = "qor-pass";

/// The passes of the full flow; `&read` stands for the input as read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pass {
    Read,
    Scorr,
    Sweep,
    Dc2,
    Dch,
    If,
    Mfs,
}

impl Pass {
    /// In declaration order, so `pass as usize` indexes arrays built from it.
    const ALL: [Pass; 7] = [
        Pass::Read,
        Pass::Scorr,
        Pass::Sweep,
        Pass::Dc2,
        Pass::Dch,
        Pass::If,
        Pass::Mfs,
    ];

    /// The command as the script runs it; `if_command` is the fixture's `&if`.
    fn command(self, if_command: &str) -> &str {
        match self {
            Pass::Read => "&read",
            Pass::Scorr => "&scorr",
            Pass::Sweep => "&sweep",
            Pass::Dc2 => "&dc2",
            Pass::Dch => "&dch -f -r",
            Pass::If => if_command,
            Pass::Mfs => "&mfs",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Pass::Read => "read",
            Pass::Scorr => "scorr",
            Pass::Sweep => "sweep",
            Pass::Dc2 => "dc2",
            Pass::Dch => "dch",
            Pass::If => "if",
            Pass::Mfs => "mfs",
        }
    }

    fn maps(self) -> bool {
        matches!(self, Pass::If | Pass::Mfs)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct MapCounts {
    luts: usize,
    edges: usize,
    levels: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct PassCounts {
    ands: usize,
    /// `ch =` of `&ps`, which ABC prints only while the AIG has choices.
    choices: Option<usize>,
    mapping: Option<MapCounts>,
}

struct FlowRun {
    passes: [PassCounts; Pass::ALL.len()],
    seconds: f64,
}

/// The `&if` of the fixture's `abc.script` with its whitespace collapsed, since the flow sets
/// its flags (`-W 300` for `synth_xilinx`).
fn if_command(fixture: &Fixture) -> Result<String, ReportError> {
    let path = fixture.dir.join("abc.script");
    let text = std::fs::read_to_string(&path).map_err(io_error(&path))?;
    let commands: Vec<String> = text
        .split([';', '\n'])
        .filter(|statement| statement.split_whitespace().next() == Some("&if"))
        .map(|statement| statement.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    match commands.as_slice() {
        [command] => Ok(command.clone()),
        _ => Err(ReportError::IfCommand {
            path,
            found: commands.len(),
        }),
    }
}

fn flow_script(fixture: &Fixture, if_command: &str, output: &Path) -> String {
    let mut script = format!(
        "read_lut \"{}\"; read_box \"{}\"; &read \"{}\";",
        fixture.lut_library().display(),
        fixture.dir.join("input.box").display(),
        fixture.dir.join("input.xaig").display(),
    );
    for pass in Pass::ALL {
        if pass != Pass::Read {
            script.push_str(&format!(" {};", pass.command(if_command)));
        }
        script.push_str(&format!(" echo {PASS_MARKER} {}; &ps;", pass.tag()));
        if pass.maps() {
            script.push_str(" &ps -l;");
        }
    }
    script.push_str(&format!(" &write -n \"{}\"\n", output.display()));
    script
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            // A CSI sequence ends with a byte in `@..=~`.
            for c in chars.by_ref().skip(1) {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The number after `<key> =` in an ABC or abc-rust `&ps` line, where ABC pads it with spaces.
fn count(line: &str, key: &str) -> Option<usize> {
    let pattern = format!("{key} =");
    let (at, _) = line
        .match_indices(&pattern)
        .find(|&(at, _)| at == 0 || line[..at].ends_with(' '))?;
    let digits: String = line[at + pattern.len()..]
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Per-pass counts from the output of [`flow_script`]: the last `&ps` and `&ps -l` lines after
/// each pass marker.
fn parse_flow(log: &str) -> Result<[PassCounts; Pass::ALL.len()], FlowProblem> {
    struct Section<'a> {
        pass: Pass,
        stats: Option<&'a str>,
        mapping: Option<&'a str>,
    }
    let text = strip_ansi(log);
    let mut sections: Vec<Section> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(tag) = line.strip_prefix(PASS_MARKER) {
            let tag = tag.trim();
            let pass = Pass::ALL
                .into_iter()
                .find(|pass| pass.tag() == tag)
                .ok_or_else(|| FlowProblem::UnknownMarker(tag.to_owned()))?;
            sections.push(Section {
                pass,
                stats: None,
                mapping: None,
            });
        } else if let Some(section) = sections.last_mut() {
            if line.contains("i/o =") {
                section.stats = Some(line);
            } else if line.starts_with("Mapping (K=") {
                section.mapping = Some(line);
            }
        }
    }
    let found: Vec<Pass> = sections.iter().map(|section| section.pass).collect();
    if found != Pass::ALL {
        return Err(FlowProblem::PassOrder {
            found,
            expected: Pass::ALL,
        });
    }
    let mut passes = Vec::with_capacity(Pass::ALL.len());
    for section in &sections {
        let pass = section.pass;
        let required = |line: Option<&str>, key: &'static str| {
            line.and_then(|line| count(line, key))
                .ok_or(FlowProblem::MissingCount { pass, key })
        };
        let mapping = match section.mapping {
            Some(line) => Some(MapCounts {
                luts: required(Some(line), "lut")?,
                edges: required(Some(line), "edge")?,
                levels: required(Some(line), "lev")?,
            }),
            None if pass.maps() => return Err(FlowProblem::MissingCount { pass, key: "lut" }),
            None => None,
        };
        passes.push(PassCounts {
            ands: required(section.stats, "and")?,
            choices: section.stats.and_then(|line| count(line, "ch")),
            mapping,
        });
    }
    Ok(passes
        .try_into()
        .expect("one section per pass was checked above"))
}

fn run_flow(
    tool: Tool,
    fixture: &Fixture,
    if_command: &str,
    library: &LutLibrary,
) -> Result<FlowRun, ReportError> {
    let name = tool.name();
    let scratch = tempfile::tempdir().map_err(io_error(Path::new("temporary directory")))?;
    let output = scratch.path().join(format!("{name}.aig"));
    let script = flow_script(fixture, if_command, &output);
    let (log, seconds) = execute(&tool, fixture, &script, scratch.path())?;
    // Only validates the final mapping; the reported counts come from `&ps`.
    written_stats(name, &output, library)?;
    let passes = parse_flow(&log).map_err(|problem| ReportError::FlowOutput {
        tool: name,
        fixture: fixture.name.clone(),
        problem,
    })?;
    Ok(FlowRun { passes, seconds })
}

fn sha256(path: &Path) -> Result<String, ReportError> {
    let result = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(io_error(Path::new("sha256sum")))?;
    let stdout = String::from_utf8_lossy(&result.stdout);
    stdout
        .split_whitespace()
        .next()
        .filter(|digest| {
            result.status.success()
                && digest.len() == 64
                && digest.chars().all(|c| c.is_ascii_hexdigit())
        })
        .map(str::to_owned)
        .ok_or_else(|| ReportError::Digest {
            path: path.to_owned(),
            output: format!("{stdout}{}", String::from_utf8_lossy(&result.stderr)),
        })
}

fn cell(value: Option<usize>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| value.to_string())
}

fn counts_cells(counts: &PassCounts) -> String {
    let mapping = counts.mapping;
    format!(
        "{} | {} | {} | {} | {}",
        counts.ands,
        cell(counts.choices),
        cell(mapping.map(|m| m.luts)),
        cell(mapping.map(|m| m.edges)),
        cell(mapping.map(|m| m.levels)),
    )
}

fn full_flow_report(cli: &Cli, mfs_abc: &Path) -> Result<String, ReportError> {
    let mut out = format!(
        "Reference binaries:\n\n- yosys-abc `{}`, SHA-256 `{}`\n- mfs-abc `{}`, SHA-256 `{}`\n\n",
        cli.abc.display(),
        sha256(&cli.abc)?,
        mfs_abc.display(),
        sha256(mfs_abc)?,
    );
    let mut passes = String::from(
        "| Fixture | Pass | Reference | ref and | ref ch | ref LUTs | ref edges | ref lev | abc-rust and | abc-rust ch | abc-rust LUTs | abc-rust edges | abc-rust lev | Differs |\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let mut first = String::from("| Fixture | First pass that differs |\n|---|---|\n");
    let mut times =
        String::from("| Fixture | yosys-abc s | mfs-abc s | abc-rust s |\n|---|---|---|---|\n");
    let mut totals = [0.0f64; 3];
    // Fixtures where mfs-abc and yosys-abc differ before `&mfs`, with the first such pass.
    let mut disagreements = Vec::new();
    for fixture in fixtures(&cli.fixtures)? {
        let library = read_lut_library(&fixture.lut_library())?;
        let if_command = if_command(&fixture)?;
        let yosys = run_flow(Tool::YosysAbc(&cli.abc), &fixture, &if_command, &library)?;
        let ours = run_flow(Tool::AbcRust, &fixture, &if_command, &library)?;
        // yosys-abc 0.68 skips `&mfs` ("Abc_FrameUpdateGia(): Transformation has failed") on a
        // timing manager without boxes, so mfs-abc is the `&mfs` reference there.
        let (references, mfs_seconds) = match fixture.kind {
            FixtureKind::Lut { .. } => {
                let mfs = run_flow(Tool::MfsAbc(mfs_abc), &fixture, &if_command, &library)?;
                if let Some(pass) = Pass::ALL.into_iter().find(|&pass| {
                    pass != Pass::Mfs && yosys.passes[pass as usize] != mfs.passes[pass as usize]
                }) {
                    disagreements.push(format!(
                        "{} (`{}`)",
                        fixture.name,
                        pass.command(&if_command)
                    ));
                }
                let references = Pass::ALL.map(|pass| match pass {
                    Pass::Mfs => ("mfs-abc", mfs.passes[pass as usize]),
                    _ => ("yosys-abc", yosys.passes[pass as usize]),
                });
                (references, Some(mfs.seconds))
            }
            FixtureKind::Xilinx => (
                Pass::ALL.map(|pass| ("yosys-abc", yosys.passes[pass as usize])),
                None,
            ),
        };

        let mut first_difference = None;
        for (pass, ((reference, theirs), ours)) in Pass::ALL
            .into_iter()
            .zip(references.iter().zip(&ours.passes))
        {
            let differs = theirs != ours;
            if differs && first_difference.is_none() {
                first_difference = Some(pass);
            }
            passes.push_str(&format!(
                "| {} | `{}` | {} | {} | {} | {} |\n",
                fixture.name,
                pass.command(&if_command),
                reference,
                counts_cells(theirs),
                counts_cells(ours),
                if differs { "differs" } else { "" },
            ));
        }
        first.push_str(&format!(
            "| {} | {} |\n",
            fixture.name,
            first_difference.map_or_else(
                || "none".to_owned(),
                |pass| format!("`{}`", pass.command(&if_command))
            )
        ));

        totals[0] += yosys.seconds;
        if let Some(seconds) = mfs_seconds {
            totals[1] += seconds;
        }
        totals[2] += ours.seconds;
        times.push_str(&format!(
            "| {} | {:.3} | {} | {:.3} |\n",
            fixture.name,
            yosys.seconds,
            mfs_seconds.map_or_else(|| "-".to_owned(), |s| format!("{s:.3}")),
            ours.seconds,
        ));
    }
    times.push_str(&format!(
        "| Total | {:.3} | {:.3} | {:.3} |\n",
        totals[0], totals[1], totals[2]
    ));

    out.push_str(&passes);
    out.push('\n');
    out.push_str(&first);
    out.push('\n');
    if disagreements.is_empty() {
        out.push_str(
            "mfs-abc agrees with yosys-abc on every pass before `&mfs` on every `<design>_k<K>` fixture, so both start `&mfs` from the same mapping.\n",
        );
    } else {
        out.push_str(&format!(
            "mfs-abc differs from yosys-abc before `&mfs` on {}, so the `&mfs` row there does not start from the reference `&if` mapping.\n",
            disagreements.join(", ")
        ));
    }
    out.push('\n');
    out.push_str(&times);
    Ok(out)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.mode {
        None => report(&cli),
        Some(Mode::FullFlow { mfs_abc }) => full_flow_report(&cli, mfs_abc),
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
