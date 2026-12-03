mod common;

use std::path::{Path, PathBuf};

use abc_rust::aig::{Aig, Lit, Var};
use abc_rust::design::Design;
use abc_rust::io::{BoxLibrary, read_xaig};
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
    let lut = fixture_lut(&dir);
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

fn lit_word(sim: &[u64], lit: Lit) -> u64 {
    sim[lit.var().index()] ^ if lit.is_complemented() { u64::MAX } else { 0 }
}

fn simulate_ands(aig: &Aig, sim: &mut [u64]) {
    for var in aig.and_vars() {
        let (fanin0, fanin1) = aig.fanins(var);
        sim[var.index()] = lit_word(sim, fanin0) & lit_word(sim, fanin1);
    }
}

fn simulate(design: &Design, pi_words: &[u64], black_words: &[Vec<u64>]) -> Vec<u64> {
    let aig = design.aig();
    let mut sim = vec![0; aig.num_vars()];
    for (ci, &word) in aig.cis().iter().zip(pi_words) {
        sim[ci.index()] = word;
    }
    let Some(tim) = design.timing() else {
        simulate_ands(aig, &mut sim);
        return sim;
    };
    let box_aig = design.box_aig();
    for (index, b) in tim.boxes().iter().enumerate() {
        simulate_ands(aig, &mut sim);
        let outputs = &aig.cis()[b.output_range()];
        if b.black {
            for (ci, &word) in outputs.iter().zip(&black_words[index]) {
                sim[ci.index()] = word;
            }
            continue;
        }
        let box_aig = box_aig.unwrap();
        let mut box_sim = vec![0; box_aig.num_vars()];
        for (ci, &co) in box_aig.cis().iter().zip(&aig.cos()[b.input_range()]) {
            box_sim[ci.index()] = lit_word(&sim, co);
        }
        simulate_ands(box_aig, &mut box_sim);
        let box_cos = &box_aig.cos()[b.output_first - tim.pi_num()..][..b.outputs];
        for (ci, &co) in outputs.iter().zip(box_cos) {
            sim[ci.index()] = lit_word(&box_sim, co);
        }
    }
    simulate_ands(aig, &mut sim);
    sim
}

fn fixture_lut(dir: &Path) -> PathBuf {
    ["lutdefs.txt", "input.lut"]
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("{} has no LUT library", dir.display()))
}

#[rstest]
#[case("ctrl_k6")]
#[case("cavlc_k4")]
#[case("i2c_k6")]
#[case("router_k4")]
#[case("picorv32_xilinx")]
fn verify_obj_id_map_matches_simulation(#[case] fixture: &str) {
    let dir = manifest_dir().join("tests/fixtures").join(fixture);
    let out = tempfile::tempdir().unwrap();
    let (lut, boxes, spec_path) = (
        fixture_lut(&dir),
        dir.join("input.box"),
        dir.join("input.xaig"),
    );
    let (written, rewritten) = (out.path().join("y.aig"), out.path().join("again.aig"));
    let script = format!(
        "read_lut \"{}\"; read_box \"{}\"; &read \"{}\"; &dc2; &if; &verify -y; &write -n \"{}\"",
        lut.display(),
        boxes.display(),
        spec_path.display(),
        written.display()
    );
    run_script(&script, &mut std::io::sink()).unwrap();
    let again = format!(
        "read_lut \"{}\"; read_box \"{}\"; &read \"{}\"; &write -n \"{}\"",
        lut.display(),
        boxes.display(),
        written.display(),
        rewritten.display()
    );
    run_script(&again, &mut std::io::sink()).unwrap();
    let bytes = std::fs::read(&written).unwrap();
    assert_eq!(std::fs::read(&rewritten).unwrap(), bytes);

    let library = BoxLibrary::parse(&std::fs::read_to_string(&boxes).unwrap()).unwrap();
    let spec = read_xaig(&std::fs::read(&spec_path).unwrap(), Some(&library)).unwrap();
    let implementation = read_xaig(&bytes, Some(&library)).unwrap();
    let map = implementation
        .obj_id_map
        .expect("the file has a `y` section");
    let (spec_aig, impl_aig) = (spec.design.aig(), implementation.design.aig());
    let pi_num = spec
        .design
        .timing()
        .map_or(spec_aig.cis().len(), |tim| tim.pi_num());
    let po_num = spec
        .design
        .timing()
        .map_or(spec_aig.cos().len(), |tim| tim.po_num());
    assert!(
        map.cos[map.cos.len() - po_num..]
            .iter()
            .all(Option::is_some),
        "every PO is mapped"
    );
    assert!(
        impl_aig.cis()[..pi_num]
            .iter()
            .all(|ci| map.vars[ci.index()].is_some()),
        "every PI is mapped"
    );
    assert!(
        impl_aig
            .and_vars()
            .any(|var| map.vars[var.index()].is_some()),
        "some AND is mapped"
    );
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next_word = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let boxes = spec.design.timing().map_or(&[][..], |tim| tim.boxes());
    for _ in 0..8 {
        let pi_words: Vec<u64> = (0..pi_num).map(|_| next_word()).collect();
        let black_words: Vec<Vec<u64>> = boxes
            .iter()
            .map(|b| (0..b.outputs).map(|_| next_word()).collect())
            .collect();
        let spec_sim = simulate(&spec.design, &pi_words, &black_words);
        let impl_sim = simulate(&implementation.design, &pi_words, &black_words);
        let spec_word = |object: usize, complemented: bool| {
            let lit = match object.checked_sub(spec_aig.num_vars()) {
                Some(co) => spec_aig.cos()[co],
                None => Lit::new(Var::from_index(object), false),
            };
            lit_word(&spec_sim, lit.not_cond(complemented))
        };
        let rows = map
            .vars
            .iter()
            .enumerate()
            .map(|(var, row)| (impl_sim[var], row));
        let co_rows = impl_aig
            .cos()
            .iter()
            .zip(&map.cos)
            .map(|(&co, row)| (lit_word(&impl_sim, co), row));
        for (word, row) in rows.chain(co_rows) {
            if let Some(lit) = row {
                assert_eq!(
                    word,
                    spec_word(lit.object(), lit.is_complemented()),
                    "{lit:?}"
                );
            }
        }
    }
}
