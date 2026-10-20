mod common;

use abc_rust::aig::{Aig, Lit, Var};
use abc_rust::io::{LutLibrary, Xaig, read_xaig};
use abc_rust::map::{
    MapInput, MapLutParams, MapWarning, MappedNetwork, Network, TimingManager, map_luts,
    map_network,
};
use common::{fixture_bytes, fixture_text};
use rstest::rstest;

fn load(design: &str, k: usize) -> (Xaig, LutLibrary) {
    let x = read_xaig(&fixture_bytes(design, k, "input.xaig"), None).unwrap();
    let lib = LutLibrary::parse(&fixture_text(design, k, "lutdefs.txt")).unwrap();
    (x, lib)
}

#[rstest]
#[case("edge_cases", 4)]
#[case("edge_cases", 6)]
#[case("ctrl", 4)]
#[case("ctrl", 6)]
#[case("router", 6)]
#[case("cavlc", 6)]
#[case("i2c", 4)]
#[case("i2c", 6)]
fn mapping_on_fixtures_is_valid(#[case] design: &str, #[case] k: usize) {
    let (x, lib) = load(design, k);
    let m = map_luts(
        x.design.aig(),
        &lib,
        &x.design.ci_arrivals(),
        &MapLutParams::default(),
    )
    .unwrap();
    m.validate(x.design.aig(), k).unwrap();
}

#[test]
fn edge_cases_k6_needs_two_luts_one_level() {
    // y3 = y4 = ~(a & b) and y5 = a ^ b ^ c; the optimum is 2 LUTs at 1 level
    let (x, lib) = load("edge_cases", 6);
    let m = map_luts(
        x.design.aig(),
        &lib,
        &x.design.ci_arrivals(),
        &MapLutParams::default(),
    )
    .unwrap();
    let stats = m.stats(x.design.aig());
    assert_eq!((stats.lut_count, stats.levels), (2, 1));
}

#[test]
fn constant_fanin_is_never_a_leaf() {
    let mut aig = Aig::new();
    let a = aig.add_ci();
    let b = aig.add_ci();
    let n = aig.add_and(a, Lit::TRUE);
    let m = aig.add_and(n, b);
    aig.add_co(m);
    let lib = LutLibrary::parse("1 1 1\n2 1 1\n").unwrap();
    let mapping = map_luts(&aig, &lib, &[0.0, 0.0], &MapLutParams::default()).unwrap();
    mapping.validate(&aig, 2).unwrap();
    assert!(
        mapping
            .luts
            .iter()
            .all(|lut| !lut.leaves.contains(&Var::CONST))
    );
}

#[test]
fn unreachable_delay_target_warns_and_maps() {
    // edge_cases_k6 with unit delays: the best achievable CO arrival is 1.0
    let (x, lib) = load("edge_cases", 6);
    let params = MapLutParams {
        delay_target: Some(0.5),
        ..MapLutParams::default()
    };
    let timing = TimingManager::without_boxes(
        x.design.aig().cis().len(),
        x.design.aig().cos().len(),
        &x.design.ci_arrivals(),
    );
    let input = MapInput {
        network: Network::Plain(x.design.aig()),
        timing: &timing,
    };
    let outcome = map_network(&input, &lib, &params).unwrap();
    assert!(outcome.warnings.contains(&MapWarning::DelayTargetMissed {
        target: 0.5,
        achieved: 1.0
    }));
    let MappedNetwork::OnInput(mapping) = outcome.mapped else {
        panic!("a plain input is mapped in place")
    };
    mapping.validate(x.design.aig(), 6).unwrap();
}
