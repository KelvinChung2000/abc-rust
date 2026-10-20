mod common;

use abc_rust::script::{Command, Session, SessionError, parse_abc_script, run_script};
use common::{fixture_dir, manifest_dir};
use rstest::rstest;

#[test]
fn parses_yosys_fast_script() {
    let text = std::fs::read_to_string(fixture_dir("ctrl", 6).join("abc.script")).unwrap();
    let cmds = parse_abc_script(&text).unwrap();
    // read_lut, read_box, &read, &ps, &if -v, &ps -l, &write -n, plus echo lines, then time
    assert_eq!(
        cmds.iter()
            .filter(|c| matches!(c, Command::MapLuts(_)))
            .count(),
        1
    );
    assert!(matches!(cmds.last(), Some(Command::Time)));
}

#[test]
fn write_without_mapping_fails_and_writes_nothing() {
    let mut s = Session::new();
    s.run(
        &Command::ReadXaig(fixture_dir("ctrl", 6).join("input.xaig")),
        &mut std::io::sink(),
    )
    .unwrap();
    let out = tempfile::tempdir().unwrap();
    let err = s
        .run(
            &Command::WriteAiger(out.path().join("output.aig")),
            &mut std::io::sink(),
        )
        .unwrap_err();
    assert!(matches!(err, SessionError::NoMapping));
    assert!(!out.path().join("output.aig").exists());
}

/// AND counts of yosys-abc `read_box; &read; &sweep; &ps` on the same fixtures.
#[rstest]
#[case("cavlc_k4", 690)]
#[case("i2c_k6", 1321)]
#[case("picorv32_k4", 11946)]
#[case("picorv32_xilinx", 4207)]
fn sweep_matches_abc_and_count(#[case] fixture: &str, #[case] abc_ands: usize) {
    let dir = manifest_dir().join("tests/fixtures").join(fixture);
    let script = format!(
        "read_box \"{}\"; &read \"{}\"; &sweep; &ps",
        dir.join("input.box").display(),
        dir.join("input.xaig").display()
    );
    let mut out = Vec::new();
    run_script(&script, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let ands: usize = out
        .split("and = ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or_else(|| panic!("no AND count in `{out}`"));
    assert_eq!(ands, abc_ands);
}

/// yosys-abc counts for `read_lut; read_box; &read; &sweep; &dc2; &ps`, then
/// `&dch -f -r; &if -v; &ps -l` on the same session: ANDs after `&dc2`, LUTs and levels.
#[rstest]
#[case("cavlc_k4", 647, 289, 6)]
#[case("i2c_k6", 1113, 331, 3)]
#[case("priority_k4", 703, 259, 50)]
#[case("router_k6", 210, 51, 5)]
#[case("picorv32_k6", 10818, 2297, 8)]
fn dc2_and_dch_mapping_match_abc(
    #[case] fixture: &str,
    #[case] abc_ands: usize,
    #[case] abc_luts: usize,
    #[case] abc_levels: usize,
) {
    let dir = manifest_dir().join("tests/fixtures").join(fixture);
    let script = format!(
        "read_lut \"{}\"; read_box \"{}\"; &read \"{}\"; &sweep; &dc2; &ps; &dch -f -r; &if -v; &ps -l",
        dir.join("lutdefs.txt").display(),
        dir.join("input.box").display(),
        dir.join("input.xaig").display()
    );
    let mut out = Vec::new();
    run_script(&script, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let count = |key: &str| -> usize {
        out.split(key)
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
            .unwrap_or_else(|| panic!("no `{key}` count in `{out}`"))
    };
    assert_eq!(
        (count("and = "), count("lut = "), count("lev = ")),
        (abc_ands, abc_luts, abc_levels)
    );
}

const FULL_SCRIPT: &str = "&scorr; &sweep; &dc2; &dch -f -r; &if -v; &mfs; &ps -l";
/// The commands of the fixture's `abc.script` (`synth_xilinx -abc9 -dff`), with `&ps` added.
const XILINX_IF: &str = "&scorr; &sweep; &dc2; &dch -f -r; &if -W 300 -v; &ps; &ps -l";
const XILINX_FULL: &str = "&scorr; &sweep; &dc2; &dch -f -r; &if -W 300 -v; &mfs; &ps; &ps -l";

/// `read_lut; read_box; &read; <commands>` against the reference: yosys-abc for `&scorr; &ps`,
/// and ABC built at 4161992 for the full script, because yosys-abc 0.68 skips `&mfs` when the
/// design has a timing manager.
#[rstest]
#[case("cavlc_k4", "&scorr; &ps", &[("and = ", 693)])]
#[case("i2c_k6", "&scorr; &ps", &[("and = ", 1342)])]
#[case("picorv32_xilinx", "&scorr; &ps", &[("and = ", 4178)])]
#[case("picorv32_xilinx", "&scorr; &sweep; &ps", &[("and = ", 4177)])]
#[case("picorv32_xilinx", "&scorr; &sweep; &dc2; &ps", &[("and = ", 3296)])]
#[case("picorv32_xilinx", XILINX_IF, &[("and = ", 3986), ("lut = ", 993), ("edge = ", 3920), ("lev = ", 7)])]
#[case("picorv32_xilinx", XILINX_FULL, &[("and = ", 3837), ("lut = ", 990), ("edge = ", 3883), ("lev = ", 7)])]
#[case("cavlc_k6", FULL_SCRIPT, &[("lut = ", 131), ("edge = ", 671), ("lev = ", 4)])]
#[case("i2c_k6", FULL_SCRIPT, &[("lut = ", 316), ("edge = ", 1441), ("lev = ", 3)])]
#[case("router_k4", FULL_SCRIPT, &[("lut = ", 65), ("edge = ", 204), ("lev = ", 7)])]
#[case("picorv32_k6", FULL_SCRIPT, &[("lut = ", 2292), ("edge = ", 10836), ("lev = ", 8)])]
fn scorr_and_mfs_match_abc(
    #[case] fixture: &str,
    #[case] commands: &str,
    #[case] expected: &[(&str, usize)],
) {
    let dir = manifest_dir().join("tests/fixtures").join(fixture);
    // `abc9 -lut` writes lutdefs.txt, `synth_xilinx -abc9` writes input.lut.
    let lut = ["lutdefs.txt", "input.lut"]
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("{} has no LUT library", dir.display()));
    let script = format!(
        "read_lut \"{}\"; read_box \"{}\"; &read \"{}\"; {commands}",
        lut.display(),
        dir.join("input.box").display(),
        dir.join("input.xaig").display()
    );
    let mut out = Vec::new();
    run_script(&script, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let count = |key: &str| -> usize {
        out.rsplit(key)
            .next()
            .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
            .unwrap_or_else(|| panic!("no `{key}` count in `{out}`"))
    };
    let found: Vec<(&str, usize)> = expected.iter().map(|&(key, _)| (key, count(key))).collect();
    assert_eq!(found, expected);
}

/// The `&ps` line of ABC (Gia_ManPrintStats without levels and memory) on the boxed fixture,
/// as yosys-abc prints it after the same commands.
#[rstest]
#[case("", "i/o = 516/549 boxff = 573(1) and = 4549 box = 109 bb = 12")]
#[case(
    "&scorr; &sweep; &dc2; &dch -f -r;",
    "i/o = 516/549 boxff = 563(1) and = 5339 ch = 742 box = 108 bb = 12"
)]
fn boxed_print_stats_match_abc(#[case] commands: &str, #[case] expected: &str) {
    let dir = manifest_dir().join("tests/fixtures/picorv32_xilinx");
    let script = format!(
        "read_box \"{}\"; &read \"{}\"; {commands} &ps",
        dir.join("input.box").display(),
        dir.join("input.xaig").display()
    );
    let mut out = Vec::new();
    run_script(&script, &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap().trim_end(), expected);
}
