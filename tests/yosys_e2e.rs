mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{design, design_path, fixture_dir, require_tool};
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
        "{}scratchpad -set abc9.verify 0; equiv_opt -assert abc9 -lut {k} -exe {ABC_RUST} -script +&if,-v",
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

/// `synth_xilinx -abc9 -dff` with abc-rust as the ABC executable: boxes, flop boxes, `&scorr`,
/// `&dc2`, `&dch`, boxed `&if` and `&mfs`. yosys-abc's `&verify -s`, which Yosys appends unless
/// `abc9.verify` is 0, checks the written `output.aig` against `input.xaig` through the boxes.
#[test]
fn yosys_xilinx_dff_flow_is_verified() {
    let cwd = tempfile::tempdir().unwrap();
    let script = format!(
        "read_verilog {}; hierarchy -top picorv32; scratchpad -set abc9.nocleanup 1; \
         scratchpad -set abc9.verify 0; scratchpad -set abc9.exe {ABC_RUST}; \
         synth_xilinx -flatten -abc9 -dff",
        design_path("picorv32").display()
    );
    let output = run_yosys(cwd.path(), &script);
    let log = log_of(&output);
    assert!(output.status.success(), "yosys failed:\n{log}");
    assert!(
        log.contains("ABC: Mapping (K=6) : lut = 990 edge = 3883 lev = 7"),
        "abc-rust's &ps -l differs from ABC 4161992:\n{log}"
    );
    let tmp_dirs = kept_tmp_dirs(cwd.path());
    assert_eq!(tmp_dirs.len(), 1, "expected one abc9 temp directory");
    let verify = Command::new(require_tool("yosys-abc"))
        .current_dir(&tmp_dirs[0])
        .args([
            "-q",
            "read_box input.box; &read output.aig; &verify -s input.xaig",
        ])
        .output()
        .expect("yosys-abc starts");
    let verify_log = log_of(&verify);
    assert!(
        verify_log.contains("Networks are equivalent"),
        "yosys-abc &verify -s disagrees in {}:\n{verify_log}",
        tmp_dirs[0].display()
    );
}

#[test]
fn unsupported_verify_makes_yosys_fail() {
    let cwd = tempfile::tempdir().unwrap();
    // abc9.verify keeps its default, so the script ends with &verify, which abc-rust rejects
    // before running any command.
    let script = format!(
        "{}abc9 -lut 6 -exe {ABC_RUST} -script +&if,-v",
        synth_prefix("ctrl")
    );
    let output = run_yosys(cwd.path(), &script);
    let log = log_of(&output);
    assert!(!output.status.success(), "yosys succeeded:\n{log}");
    assert!(log.contains("ABC: execution of command"), "{log}");
    for dir in kept_tmp_dirs(cwd.path()) {
        assert!(!dir.join("output.aig").exists());
    }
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
