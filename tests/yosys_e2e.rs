mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{design, design_path, fixture_dir, manifest_dir, require_tool};
use rstest::rstest;

const ABC_RUST: &str = env!("CARGO_BIN_EXE_abc-rust");

fn log_of(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn run_yosys(cwd: &Path, script: &str) -> Output {
    Command::new(require_tool("yosys"))
        .current_dir(cwd)
        .args(["-p", script])
        .output()
        .expect("yosys starts")
}

fn synth_prefix(name: &str) -> String {
    format!(
        "read_verilog {}; hierarchy -top {}; synth -flatten -noabc; scratchpad -set abc9.nocleanup 1; ",
        design_path(name).display(),
        design(name).top
    )
}

fn kept_tmp_dirs(cwd: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(cwd)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("_tmp_yosys-abc-")
        })
        .collect()
}

fn check_equiv_opt(name: &str, k: usize) {
    let cwd = tempfile::tempdir().unwrap();
    let script = format!(
        "{}equiv_opt -assert abc9 -lut {k} -exe {ABC_RUST} -script +&if,-v",
        synth_prefix(name)
    );
    let output = run_yosys(cwd.path(), &script);
    let log = log_of(&output);
    assert!(
        output.status.success(),
        "yosys failed for {name} K={k}:\n{log}"
    );
    assert!(
        log.contains("Equivalence successfully proven!"),
        "equiv_opt did not prove {name} K={k}:\n{log}"
    );
    assert!(
        log.contains("ABC: Networks are equivalent."),
        "abc-rust's &verify did not pass {name} K={k}:\n{log}"
    );

    let tmp_dirs = kept_tmp_dirs(cwd.path());
    assert!(
        !tmp_dirs.is_empty(),
        "abc9.nocleanup kept no _tmp_yosys-abc-* directory"
    );
    for dir in tmp_dirs {
        let cec = Command::new(require_tool("yosys-abc"))
            .current_dir(&dir)
            .args(["-q", "&read input.xaig; &cec output.aig"])
            .output()
            .expect("yosys-abc starts");
        let cec_log = log_of(&cec);
        assert!(
            cec_log.contains("Networks are equivalent"),
            "yosys-abc &cec disagrees for {name} K={k} in {}:\n{cec_log}",
            dir.display()
        );
    }
}

#[rstest]
fn yosys_equiv_opt_proves_mapping(
    #[values(
        "ctrl",
        "int2float",
        "router",
        "cavlc",
        "dec",
        "priority",
        "i2c",
        "edge_cases"
    )]
    design: &str,
    #[values(4, 6)] k: usize,
) {
    check_equiv_opt(design, k);
}

#[test]
#[ignore = "picorv32 equiv_opt takes about 95 s"]
fn yosys_equiv_opt_picorv32() {
    for k in [4, 6] {
        check_equiv_opt("picorv32", k);
    }
}

fn yosys_abc_verify(dir: &Path, command: &str) -> String {
    let verify = Command::new(require_tool("yosys-abc"))
        .current_dir(dir)
        .args([
            "-q",
            &format!("read_box input.box; &read output.aig; {command}"),
        ])
        .output()
        .expect("yosys-abc starts");
    log_of(&verify)
}

/// `synth_xilinx -abc9 -dff` with abc-rust as the ABC executable: boxes, flop boxes, `&scorr`,
/// `&dc2`, `&dch`, boxed `&if` and `&mfs`. Yosys appends abc-rust's `&verify -s`, and
/// yosys-abc's `&verify -s` agrees on the written `output.aig` through the boxes.
#[test]
fn yosys_xilinx_dff_flow_is_verified() {
    let cwd = tempfile::tempdir().unwrap();
    let script = format!(
        "read_verilog {}; hierarchy -top picorv32; scratchpad -set abc9.nocleanup 1; \
         scratchpad -set abc9.exe {ABC_RUST}; synth_xilinx -flatten -abc9 -dff",
        design_path("picorv32").display()
    );
    let output = run_yosys(cwd.path(), &script);
    let log = log_of(&output);
    assert!(output.status.success(), "yosys failed:\n{log}");
    assert!(
        log.contains("ABC: + &verify -s\nABC: Networks are equivalent."),
        "{log}"
    );
    assert!(
        log.contains("ABC: Mapping (K=6) : lut = 990 edge = 3883 lev = 7"),
        "abc-rust's &ps -l differs from ABC 4161992:\n{log}"
    );
    let tmp_dirs = kept_tmp_dirs(cwd.path());
    assert_eq!(tmp_dirs.len(), 1, "expected one abc9 temp directory");
    let verify_log = yosys_abc_verify(&tmp_dirs[0], "&verify -s input.xaig");
    assert!(
        verify_log.contains("Networks are equivalent"),
        "yosys-abc &verify -s disagrees in {}:\n{verify_log}",
        tmp_dirs[0].display()
    );
}

#[rstest]
#[case::lut_flow(format!(
    "{}abc9 -lut 6 -exe {ABC_RUST} -script +&if,-v",
    synth_prefix("ctrl")
))]
#[case::boxed_xilinx_flow(format!(
    "read_verilog {}; hierarchy -top picorv32; scratchpad -set abc9.nocleanup 1; \
     scratchpad -set abc9.exe {ABC_RUST}; synth_xilinx -flatten -abc9",
    design_path("picorv32").display()
))]
fn default_verify_passes(#[case] script: String) {
    let cwd = tempfile::tempdir().unwrap();
    let output = run_yosys(cwd.path(), &script);
    let log = log_of(&output);
    assert!(output.status.success(), "yosys failed:\n{log}");
    assert!(
        log.contains("ABC: + &verify\nABC: Networks are equivalent."),
        "{log}"
    );
    let tmp_dirs = kept_tmp_dirs(cwd.path());
    assert_eq!(tmp_dirs.len(), 1, "expected one abc9 temp directory");
    let verify_log = yosys_abc_verify(&tmp_dirs[0], "&verify input.xaig");
    assert!(
        verify_log.contains("Networks are equivalent"),
        "{verify_log}"
    );
}

fn flip_co(bytes: &[u8], co: usize) -> Vec<u8> {
    let mut lines: Vec<Vec<u8>> = bytes.split(|&b| b == b'\n').map(<[u8]>::to_vec).collect();
    let literal: u32 = String::from_utf8_lossy(&lines[1 + co]).parse().unwrap();
    lines[1 + co] = (literal ^ 1).to_string().into_bytes();
    lines.join(&b'\n')
}

fn run_abc_rust(cwd: &Path, script: &str) -> Output {
    let script_path = cwd.join("abc.script");
    std::fs::write(&script_path, script).unwrap();
    Command::new(ABC_RUST)
        .current_dir(cwd)
        .arg("-s")
        .arg("-f")
        .arg(&script_path)
        .output()
        .unwrap()
}

#[rstest]
#[case("ctrl", 6)]
#[case("i2c", 6)]
fn tampered_output_fails_verify(#[case] design: &str, #[case] k: usize) {
    let cwd = tempfile::tempdir().unwrap();
    let fixture = fixture_dir(design, k);
    for name in ["lutdefs.txt", "input.box", "input.xaig"] {
        std::fs::copy(fixture.join(name), cwd.path().join(name)).unwrap();
    }
    let map = run_abc_rust(
        cwd.path(),
        "read_lut lutdefs.txt; &read input.xaig; &if; &write -n mapped.aig",
    );
    assert!(map.status.success(), "{}", log_of(&map));
    let mapped = std::fs::read(cwd.path().join("mapped.aig")).unwrap();
    std::fs::write(cwd.path().join("output.aig"), flip_co(&mapped, 0)).unwrap();
    let output = run_abc_rust(
        cwd.path(),
        "read_lut lutdefs.txt; read_box input.box; &read output.aig; &verify input.xaig",
    );
    let log = log_of(&output);
    assert_eq!(output.status.code(), Some(1), "{log}");
    assert!(log.contains("Networks are NOT EQUIVALENT"), "{log}");
    let verify_log = yosys_abc_verify(cwd.path(), "&verify input.xaig");
    assert!(
        verify_log.contains("Networks are NOT EQUIVALENT"),
        "{verify_log}"
    );
}

#[rstest]
#[case::black_box_input(0, "Networks are NOT EQUIVALENT: output")]
#[case::flop_input(
    5292,
    "Networks are UNDECIDED: signal correspondence with up to 4 frames"
)]
fn tampered_spec_fails_sequential_verify(#[case] co: usize, #[case] verdict: &str) {
    let cwd = tempfile::tempdir().unwrap();
    let dir = manifest_dir().join("tests/fixtures/picorv32_xilinx");
    let spec = std::fs::read(dir.join("input.xaig")).unwrap();
    std::fs::write(cwd.path().join("spec.xaig"), flip_co(&spec, co)).unwrap();
    let script = format!(
        "read_lut {lut}; read_box {boxes}; &read {xaig}; &scorr; &sweep; &dc2; &dch -f -r; \
         &if -W 300; &mfs; &write -n output.aig; &verify -s spec.xaig",
        lut = dir.join("input.lut").display(),
        boxes = dir.join("input.box").display(),
        xaig = dir.join("input.xaig").display(),
    );
    let output = run_abc_rust(cwd.path(), &script);
    let log = log_of(&output);
    assert_eq!(output.status.code(), Some(1), "{log}");
    assert!(log.contains(verdict), "{log}");
    assert!(!cwd.path().join("output.aig").exists());
}

#[test]
fn runtime_failure_removes_written_output() {
    let cwd = tempfile::tempdir().unwrap();
    std::fs::create_dir(cwd.path().join("out")).unwrap();
    let fixture = fixture_dir("ctrl", 6);
    let script = format!(
        "read_lut {lut}; &read {xaig}; &if; &write -n out/output.aig; read_lut {missing}",
        lut = fixture.join("lutdefs.txt").display(),
        xaig = fixture.join("input.xaig").display(),
        missing = cwd.path().join("missing.lut").display(),
    );
    let script_path = cwd.path().join("abc.script");
    std::fs::write(&script_path, script).unwrap();
    let output = Command::new(ABC_RUST)
        .current_dir(cwd.path())
        .arg("-s")
        .arg("-f")
        .arg(&script_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("Error:"), "stderr: {stderr}");
    assert!(!cwd.path().join("out/output.aig").exists());
}
