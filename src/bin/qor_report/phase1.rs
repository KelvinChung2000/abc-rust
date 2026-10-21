//! The default mode: `&if` alone on every `<design>_k<K>` fixture.

use std::path::Path;

use abc_rust::io::LutLibrary;
use abc_rust::map::MappingStats;

use crate::fixture::{
    Fixture, FixtureKind, Tool, execute, fixtures, read_lut_library, written_stats,
};
use crate::{Cli, ReportError, io_error};

struct Run {
    stats: MappingStats,
    seconds: f64,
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

pub(crate) fn report(cli: &Cli) -> Result<String, ReportError> {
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
