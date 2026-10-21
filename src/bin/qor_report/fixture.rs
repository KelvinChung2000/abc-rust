//! Fixture discovery and running a tool on a fixture.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use abc_rust::io::{LutLibrary, read_xaig};
use abc_rust::map::MappingStats;
use abc_rust::script::run_script;

use crate::{ReportError, io_error};

pub(crate) enum FixtureKind {
    /// `abc9 -lut <K>`, with `lutdefs.txt`.
    Lut { design: String, k: usize },
    /// `synth_xilinx -abc9 -dff`, with `input.lut`, boxes and flop boxes.
    Xilinx,
}

pub(crate) struct Fixture {
    pub(crate) name: String,
    pub(crate) kind: FixtureKind,
    pub(crate) dir: PathBuf,
}

impl Fixture {
    pub(crate) fn lut_library(&self) -> PathBuf {
        self.dir.join(match self.kind {
            FixtureKind::Lut { .. } => "lutdefs.txt",
            FixtureKind::Xilinx => "input.lut",
        })
    }
}

/// The `<design>_k<K>` fixtures sorted by design and K, then the `<design>_xilinx` fixtures.
pub(crate) fn fixtures(root: &Path) -> Result<Vec<Fixture>, ReportError> {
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

pub(crate) enum Tool<'a> {
    YosysAbc(&'a Path),
    /// The `&mfs` reference on fixtures without boxes.
    MfsAbc(&'a Path),
    AbcRust,
}

impl Tool<'_> {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Tool::YosysAbc(_) => "yosys-abc",
            Tool::MfsAbc(_) => "mfs-abc",
            Tool::AbcRust => "abc-rust",
        }
    }
}

/// Runs `script` in `scratch` and returns the tool's output and its wall-clock seconds.
pub(crate) fn execute(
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
pub(crate) fn written_stats(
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

pub(crate) fn read_lut_library(path: &Path) -> Result<LutLibrary, ReportError> {
    let text = std::fs::read_to_string(path).map_err(io_error(path))?;
    LutLibrary::parse(&text).map_err(|source| ReportError::Library {
        path: path.to_owned(),
        source,
    })
}
