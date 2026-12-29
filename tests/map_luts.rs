mod common;

use abc_rust::aig::{Aig, Lit, Var};
use abc_rust::io::{LutEntry, LutLibrary, PinDelays, Xaig, read_xaig};
use abc_rust::map::{
    DistanceTable, MapInput, MapLutParams, MapWarning, MappedNetwork, Network, NodeWires, Position,
    TimingManager, map_luts, map_network,
};
use abc_rust::opt::dar::{DchSnapshotParams, choice_miter, dch_snapshots};
use abc_rust::proof::dch::{DchParams, compute_choices};
use abc_rust::sat::BatSat;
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
        wires: None,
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

fn per_pin_library(k: usize) -> LutLibrary {
    LutLibrary::from_entries(
        (1..=k)
            .map(|size| LutEntry {
                area: size as f32,
                pin_delays: PinDelays::PerPin(
                    (0..size).map(|pin| 0.4 + 0.15 * pin as f32).collect(),
                ),
            })
            .collect(),
    )
    .unwrap()
}

#[rstest]
#[case("ctrl", 4, false, 0.0, false, false)]
#[case("i2c", 4, true, 0.0, false, false)]
#[case("i2c", 6, true, 0.25, false, false)]
#[case("router", 6, false, 0.25, true, false)]
#[case("cavlc", 6, true, 0.25, true, false)]
#[case("ctrl", 4, false, 0.0, false, true)]
#[case("i2c", 6, true, 0.25, false, true)]
fn mapping_delay_equals_mapper_final_delay(
    #[case] design: &str,
    #[case] k: usize,
    #[case] per_pin: bool,
    #[case] wire_delay: f32,
    #[case] choices: bool,
    #[case] placed: bool,
) {
    let (x, unit) = load(design, k);
    let library = if per_pin { per_pin_library(k) } else { unit };
    let aig = x.design.aig();
    let arrivals: Vec<f32> = (0..aig.cis().len())
        .map(|ci| (ci % 5) as f32 * 0.3)
        .collect();
    let timing = TimingManager::without_boxes(aig.cis().len(), aig.cos().len(), &arrivals);
    let snapshots = dch_snapshots(
        aig,
        &DchSnapshotParams {
            light_synthesis: true,
        },
    )
    .unwrap();
    let choice_aig = compute_choices(
        &choice_miter(&snapshots),
        snapshots.len(),
        &DchParams::abc9_dch(),
        BatSat::default,
    )
    .unwrap();
    let network = match choices {
        true => Network::Choices(&choice_aig),
        false => Network::Plain(aig),
    };
    let params = MapLutParams {
        wire_delay,
        ..MapLutParams::default()
    };
    let table = DistanceTable::new(vec![vec![0.1, 0.3, 0.4]; 4]).unwrap();
    let scattered = |i: usize| Position {
        x: (i * 7 % 13) as f32 / 4.0,
        y: (i * 5 % 11) as f32 / 5.0,
    };
    let wires = placed.then(|| NodeWires {
        vars: (0..aig.num_vars()).map(|i| Some(scattered(i))).collect(),
        cos: (0..aig.cos().len()).map(scattered).collect(),
        delay: &table,
    });
    let outcome = map_network(
        &MapInput {
            network,
            timing: &timing,
            wires: wires.as_ref(),
        },
        &library,
        &params,
    )
    .unwrap();
    let (mapped_aig, mapping) = match outcome.mapped {
        MappedNetwork::OnInput(mapping) => (aig.clone(), mapping),
        MappedNetwork::Rebuilt { aig, mapping } => (aig, mapping),
    };
    let delay = mapping.delay(&mapped_aig, &library, wire_delay, wires.as_ref(), &arrivals);
    assert!(
        (delay - outcome.delay).abs() <= 1e-4,
        "evaluator {delay} against mapper {}",
        outcome.delay
    );
}
