mod common;

use abc_rust::aig::strash::strash_and_cleanup;
use abc_rust::aig::{Aig, Lit, Node, Var};
use abc_rust::design::Design;
use abc_rust::io::{BoxLibrary, read_xaig, write_mapped_aiger};
use abc_rust::map::{Lut, LutMapping};
use abc_rust::tim::TimingManager;
use common::{fixture_bytes, manifest_dir};
use rstest::rstest;

#[rstest]
#[case("edge_cases", 4, 4, 6, 7)]
#[case("edge_cases", 6, 4, 6, 7)]
#[case("ctrl", 6, 7, 26, 174)]
fn reads_fixture_header(
    #[case] design: &str,
    #[case] k: usize,
    #[case] cis: usize,
    #[case] cos: usize,
    #[case] ands: usize,
) {
    let x = read_xaig(&fixture_bytes(design, k, "input.xaig"), None).unwrap();
    assert_eq!(
        (
            x.design.aig().cis().len(),
            x.design.aig().cos().len(),
            x.design.aig().num_ands()
        ),
        (cis, cos, ands)
    );
    assert_eq!(x.design.ci_arrivals().len(), cis);
    assert!(x.mapping.is_none());
}

#[test]
fn edge_case_co_literals_are_preserved() {
    let x = read_xaig(&fixture_bytes("edge_cases", 6, "input.xaig"), None).unwrap();
    let raw: Vec<u32> = x.design.aig().cos().iter().map(|l| l.raw()).collect();
    assert_eq!(raw, vec![0, 2, 3, 11, 11, 22]);
}

#[test]
fn reads_abc_mapping_section() {
    let x = read_xaig(&fixture_bytes("edge_cases", 6, "abc_output.aig"), None).unwrap();
    let m = x.mapping.unwrap();
    assert_eq!(m.luts.len(), 2);
    assert_eq!((m.luts[0].root.index(), m.luts[0].leaves.len()), (5, 2));
    assert_eq!((m.luts[1].root.index(), m.luts[1].leaves.len()), (11, 3));
    m.validate(x.design.aig(), 6).unwrap();
}

/// Offset of the `h` section letter in a Yosys XAIG without boxes (`h` length 24).
fn h_offset(bytes: &[u8]) -> usize {
    bytes
        .windows(5)
        .position(|w| w == b"h\0\0\0\x18")
        .expect("fixture has an h section of length 24")
}

/// The counts yosys-abc prints for `read_box input.box; &read input.xaig; &ps`: `i/o`,
/// `boxff`, `and`, `box` and `bb`.
#[rstest]
#[case("picorv32_xilinx", (516, 549), (573, 1), 4549, 109, 12)]
fn reads_boxed_fixture(
    #[case] fixture: &str,
    #[case] io: (usize, usize),
    #[case] boxff: (usize, usize),
    #[case] ands: usize,
    #[case] boxes: usize,
    #[case] black_boxes: usize,
) {
    let dir = manifest_dir().join("tests/fixtures").join(fixture);
    let library =
        BoxLibrary::parse(&std::fs::read_to_string(dir.join("input.box")).unwrap()).unwrap();
    let x = read_xaig(
        &std::fs::read(dir.join("input.xaig")).unwrap(),
        Some(&library),
    )
    .unwrap();
    let design = &x.design;
    let timing = design.timing().unwrap();
    let flops = design.reg_box_num();
    assert_eq!((timing.pi_num() - flops, timing.po_num() - flops), io);
    assert_eq!((flops, design.clock_domain_num()), boxff);
    assert_eq!(strash_and_cleanup(design.aig()).num_ands(), ands);
    assert_eq!(design.box_num() - flops, boxes);
    assert_eq!(
        timing.boxes().iter().filter(|b| b.black).count(),
        black_boxes
    );
}

fn mutate(which: &str, value: u32) -> Vec<u8> {
    let mut bytes = fixture_bytes("edge_cases", 6, "input.xaig");
    match which {
        "i" => {
            let i = h_offset(&bytes) + 29;
            assert_eq!(bytes[i], b'i');
            let old = u32::from_be_bytes(bytes[i + 1..i + 5].try_into().unwrap()) as usize;
            bytes[i + 1..i + 5].copy_from_slice(&value.to_be_bytes());
            bytes.drain(i + 5 + value as usize..i + 5 + old);
        }
        "h_boxnum" => {
            let at = h_offset(&bytes) + 25;
            bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
        }
        "header_l" => {
            let line_end = bytes.iter().position(|&b| b == b'\n').unwrap();
            let header = String::from_utf8(bytes[..line_end].to_vec()).unwrap();
            let mut fields: Vec<String> = header.split(' ').map(str::to_owned).collect();
            fields[3] = value.to_string();
            bytes.splice(..line_end, fields.join(" ").into_bytes());
        }
        "y_length" => {
            let at = h_offset(&bytes);
            let section = [
                b"y".as_slice(),
                &value.to_be_bytes(),
                &vec![0xff; value as usize],
            ];
            bytes.splice(at..at, section.concat());
        }
        other => panic!("unknown mutation {other}"),
    }
    bytes
}

#[rstest]
#[case::arrival_length("i", 12, &["`i`", "12", "16"])]
#[case::boxes("h_boxnum", 1, &["`h`", "boxNum = 1", "boxNum = 0"])]
#[case::latches("header_l", 1, &["header", "L = 1", "L = 0"])]
#[case::obj_id_map_length("y_length", 8, &["`y`", "8 bytes", "= 72"])]
fn rejects_malformed(#[case] which: &str, #[case] value: u32, #[case] expected: &[&str]) {
    let message = read_xaig(&mutate(which, value), None)
        .unwrap_err()
        .to_string();
    for part in expected {
        assert!(
            message.contains(part),
            "error `{message}` does not mention `{part}`"
        );
    }
}

#[rstest]
#[case("edge_cases", 6)]
#[case("ctrl", 4)]
#[case("i2c", 6)]
fn round_trips_abc_output(#[case] design: &str, #[case] k: usize) {
    let abc = read_xaig(&fixture_bytes(design, k, "abc_output.aig"), None).unwrap();
    let mapping = abc.mapping.clone().unwrap();
    let bytes = write_mapped_aiger(&abc.design, &mapping, None);
    let back = read_xaig(&bytes, None).unwrap();
    assert_eq!(back.design.aig().cos(), abc.design.aig().cos());
    assert_eq!(back.mapping.unwrap().luts.len(), mapping.luts.len());
}

#[test]
fn writer_orders_fanins_and_renumbers() {
    let mut aig = Aig::new();
    let a = aig.add_ci(); // var 1
    let n = aig.add_and(a, !a); // var 2, fanin0 raw 2 < fanin1 raw 3
    let b = aig.add_ci(); // var 3, a CI after an AND
    aig.add_co(n);
    aig.add_co(b);
    let design = Design::new(aig, Some(TimingManager::start(2, 2)), None, None, None).unwrap();
    let mapping = LutMapping {
        luts: vec![Lut {
            root: n.var(),
            leaves: vec![a.var()],
        }],
    };
    let back = read_xaig(&write_mapped_aiger(&design, &mapping, None), None).unwrap();
    assert_eq!(
        back.design.aig().cis(),
        &[Var::from_index(1), Var::from_index(2)]
    );
    assert_eq!(
        back.design.aig().node(Var::from_index(3)),
        Node::And {
            fanin0: Lit::from_raw(3),
            fanin1: Lit::from_raw(2)
        }
    );
    assert_eq!(
        back.design
            .aig()
            .cos()
            .iter()
            .map(|l| l.raw())
            .collect::<Vec<_>>(),
        vec![6, 4]
    );
    assert_eq!(
        back.mapping.unwrap().luts,
        vec![Lut {
            root: Var::from_index(3),
            leaves: vec![Var::from_index(1)]
        }]
    );
}
