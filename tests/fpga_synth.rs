mod common;

use abc_rust::aig::{Aig, Lit, Var};
use abc_rust::fpga::{
    CiArrivals, DelayBound, FpgaSynthError, FpgaSynthParams, LutArch, PlacedWires, Recipe,
    SynthGoal, SynthRound, SynthTiming, WireDelay, synthesize, synthesize_best,
    synthesize_each_round, synthesize_rounds,
};
use abc_rust::io::{LutEntry, LutLibrary, PinDelays, read_xaig};
use abc_rust::map::{DistanceTable, Lut, LutMapping, Position};
use abc_rust::opt::dar::{ResubParams, resub_aig};
use abc_rust::opt::lutpack::{LutpackParams, lutpack};
use abc_rust::proof::dch::{DchParams, compute_choices};
use abc_rust::sat::BatSat;
use common::fixture_bytes;
use rstest::rstest;

fn load_aig(design: &str, k: usize) -> Aig {
    let x = read_xaig(&fixture_bytes(design, k, "input.xaig"), None).unwrap();
    x.design.aig().clone()
}

/// Evaluates an AIG exhaustively for `<= 10` CIs and returns the output bit vectors.
fn eval_exhaustive(aig: &Aig) -> Vec<Vec<bool>> {
    let n_cis = aig.cis().len();
    assert!(n_cis <= 10);
    let n_rows = 1usize << n_cis;
    let mut vals = vec![false; aig.num_vars()];
    let mut outputs = vec![Vec::with_capacity(n_rows); aig.cos().len()];
    for row in 0..n_rows {
        vals[0] = false;
        for (i, &ci) in aig.cis().iter().enumerate() {
            vals[ci.index()] = (row >> i) & 1 != 0;
        }
        for idx in 1..aig.num_vars() {
            let v = abc_rust::aig::Var::from_index(idx);
            if let abc_rust::aig::Node::And { fanin0, fanin1 } = aig.node(v) {
                let b0 = vals[fanin0.var().index()] ^ fanin0.is_complemented();
                let b1 = vals[fanin1.var().index()] ^ fanin1.is_complemented();
                vals[idx] = b0 && b1;
            }
        }
        for (co, &lit) in aig.cos().iter().enumerate() {
            outputs[co].push(vals[lit.var().index()] ^ lit.is_complemented());
        }
    }
    outputs
}

/// Checks combinational equivalence of two AIGs with identical CI/CO counts via SAT miter (`dch`).
fn assert_equiv(a: &Aig, b: &Aig) {
    assert_eq!(a.cis().len(), b.cis().len());
    assert_eq!(a.cos().len(), b.cos().len());
    if a.cis().len() <= 8 {
        assert_eq!(eval_exhaustive(a), eval_exhaustive(b));
        return;
    }
    // Build miter via `choice_miter` + `compute_choices`: every CO pair must become equivalent.
    let miter = abc_rust::opt::dar::choice_miter(&[a.clone(), b.clone()]);
    let choices = compute_choices(&miter, 2, &DchParams::abc9_dch(), BatSat::default).unwrap();
    // Verify using BatSat directly on an XOR miter of all COs.
    let mut combined = Aig::new();
    let cis: Vec<Lit> = (0..a.cis().len()).map(|_| combined.add_ci()).collect();
    let copy_aig = |src: &Aig, dst: &mut Aig, cis: &[Lit]| -> Vec<Lit> {
        let mut map = vec![Lit::FALSE; src.num_vars()];
        for (i, &ci) in src.cis().iter().enumerate() {
            map[ci.index()] = cis[i];
        }
        for idx in 1..src.num_vars() {
            let v = abc_rust::aig::Var::from_index(idx);
            if let abc_rust::aig::Node::And { fanin0, fanin1 } = src.node(v) {
                let l0 = map[fanin0.var().index()].not_cond(fanin0.is_complemented());
                let l1 = map[fanin1.var().index()].not_cond(fanin1.is_complemented());
                map[idx] = dst.append_and2(l0, l1);
            }
        }
        src.cos()
            .iter()
            .map(|&l| map[l.var().index()].not_cond(l.is_complemented()))
            .collect()
    };
    let cos_a = copy_aig(a, &mut combined, &cis);
    let cos_b = copy_aig(b, &mut combined, &cis);
    let _ = choices;
    // Check equivalence via SAT solver on XOR of each CO pair.
    use abc_rust::sat::{SatLit, SatOutcome, SatSolver, SatVar};
    let mut solver = BatSat::default();
    let sat_vars: Vec<SatVar> = (0..combined.num_vars()).map(|_| solver.new_var()).collect();
    // Const0 is false.
    assert!(solver.add_clause(&[SatLit::new(sat_vars[0], true)]));
    let to_sat = |l: Lit| SatLit::new(sat_vars[l.var().index()], l.is_complemented());
    for (idx, &sat_var) in sat_vars.iter().enumerate().skip(1) {
        let v = abc_rust::aig::Var::from_index(idx);
        if let abc_rust::aig::Node::And { fanin0, fanin1 } = combined.node(v) {
            let y = SatLit::positive(sat_var);
            let x0 = to_sat(fanin0);
            let x1 = to_sat(fanin1);
            assert!(solver.add_clause(&[!y, x0]));
            assert!(solver.add_clause(&[!y, x1]));
            assert!(solver.add_clause(&[y, !x0, !x1]));
        }
    }
    for (i, (&la, &lb)) in cos_a.iter().zip(&cos_b).enumerate() {
        let sa = to_sat(la);
        let sb = to_sat(lb);
        assert_eq!(
            solver.solve(&[sa, !sb], None),
            SatOutcome::Unsat,
            "CO {i} differs (a=1, b=0)"
        );
        assert_eq!(
            solver.solve(&[!sa, sb], None),
            SatOutcome::Unsat,
            "CO {i} differs (a=0, b=1)"
        );
    }
}

#[test]
fn lutpack_ashenhurst_repacks_3_luts_into_2() {
    // f(a, b, c, d, e) = ((a ^ b) & (c | d)) ^ e
    // Construct as 3 separate 2-input LUTs: u = a ^ b, v = c | d, w = (u & v) ^ e
    // Over 5 inputs {a, b, c, d, e}, an MFFC of 3 LUTs can be repacked into 2 4-LUTs:
    // G(a, b, c, d) = (a ^ b) & (c | d), H(G, e) = G ^ e!
    let mut aig = Aig::new();
    let a = aig.add_ci();
    let b = aig.add_ci();
    let c = aig.add_ci();
    let d = aig.add_ci();
    let e = aig.add_ci();
    let xor = |aig: &mut Aig, x: Lit, y: Lit| {
        let t0 = aig.append_and2(x, !y);
        let t1 = aig.append_and2(!x, y);
        !aig.append_and2(!t0, !t1)
    };
    let u = xor(&mut aig, a, b);
    let v = !aig.append_and2(!c, !d);
    let uv = aig.append_and2(u, v);
    let w = xor(&mut aig, uv, e);
    aig.add_co(w);

    let mapping = LutMapping {
        luts: vec![
            Lut {
                root: u.var(),
                leaves: vec![a.var(), b.var()],
            },
            Lut {
                root: v.var(),
                leaves: vec![c.var(), d.var()],
            },
            Lut {
                root: w.var(),
                leaves: vec![u.var(), v.var(), e.var()],
            },
        ],
    };
    mapping.validate(&aig, 4).unwrap();
    let (packed_aig, packed_map) = lutpack(&aig, &mapping, &LutpackParams::new(4));
    packed_map.validate(&packed_aig, 4).unwrap();
    assert_equiv(&aig, &packed_aig);
    assert!(
        packed_map.luts.len() <= 2,
        "expected 3-LUT MFFC to repack into 2 4-LUTs, got {}",
        packed_map.luts.len()
    );
}

#[rstest]
#[case("i2c", 4, 1, 1, 0, false)]
#[case("cavlc", 4, 2, 1, 4, false)]
#[case("priority", 4, 0, 1, 4, false)]
#[case("int2float", 6, 1, 1, 4, false)]
#[case("i2c", 4, 1, 1, 4, true)]
#[case("router", 6, 1, 1, 4, true)]
#[case("cavlc", 6, 1, 2, 0, false)]
#[case("i2c", 4, 0, 2, 4, false)]
#[case("int2float", 6, 1, 2, 4, true)]
fn lutpack_decomposition_preserves_equivalence(
    #[case] design: &str,
    #[case] k: usize,
    #[case] shared_vars: usize,
    #[case] max_bound_functions: usize,
    #[case] max_cone_luts: usize,
    #[case] preserve_depth: bool,
) {
    let aig = load_aig(design, k);
    let mapped = synthesize(&aig, &FpgaSynthParams::delay(k)).unwrap();
    let params = LutpackParams {
        shared_vars,
        max_bound_functions,
        max_cone_luts,
        preserve_depth,
        ..LutpackParams::new(k)
    };
    let (packed_aig, packed_map) = lutpack(&mapped.aig, &mapped.mapping, &params);
    packed_map.validate(&packed_aig, k).unwrap();
    assert_equiv(&aig, &packed_aig);
    let (before, after) = (
        mapped.mapping.stats(&mapped.aig),
        packed_map.stats(&packed_aig),
    );
    assert!(after.lut_count <= before.lut_count);
    assert!(!preserve_depth || after.levels <= before.levels);
}

#[rstest]
#[case("ctrl", 4)]
#[case("i2c", 4)]
#[case("int2float", 4)]
#[case("router", 4)]
#[case("cavlc", 4)]
fn resub_preserves_equivalence(#[case] design: &str, #[case] k: usize) {
    let aig = load_aig(design, k);
    let opt = resub_aig(&aig, &ResubParams::default()).unwrap();
    assert_equiv(&aig, &opt);
    assert!(opt.num_ands() <= aig.num_ands());
}

#[rstest]
#[case("ctrl", 4, SynthGoal::Area, 2)]
#[case("ctrl", 6, SynthGoal::Area, 2)]
#[case("i2c", 4, SynthGoal::Area, 2)]
#[case("i2c", 4, SynthGoal::Balanced { delay_relax_pct: 15 }, 2)]
#[case("i2c", 4, SynthGoal::Delay, 2)]
#[case("int2float", 4, SynthGoal::Area, 2)]
#[case("router", 6, SynthGoal::Area, 2)]
#[case("i2c", 4, SynthGoal::Area, 4)]
#[case("cavlc", 6, SynthGoal::Area, 4)]
fn fpga_synthesize_is_valid_and_equivalent(
    #[case] design: &str,
    #[case] k: usize,
    #[case] goal: SynthGoal,
    #[case] rounds: usize,
) {
    let aig = load_aig(design, k);
    let params = FpgaSynthParams {
        arch: LutArch::uniform(k),
        goal,
        rounds,
        cuts_per_node: 16,
        timing: SynthTiming::default(),
    };
    let out = synthesize(&aig, &params).unwrap();
    out.mapping.validate(&out.aig, k).unwrap();
    assert_equiv(&aig, &out.aig);
}

#[rstest]
#[case("ctrl", 5, 4, 0.55)]
#[case("i2c", 5, 4, 0.55)]
#[case("i2c", 6, 5, 0.55)]
fn fpga_synthesize_fracturable_is_valid_and_equivalent(
    #[case] design: &str,
    #[case] max_k: usize,
    #[case] sub_k: usize,
    #[case] sub_area: f32,
) {
    let aig = load_aig(design, 4);
    let params = FpgaSynthParams {
        arch: LutArch::fracturable(max_k, sub_k, sub_area),
        goal: SynthGoal::Area,
        rounds: 2,
        cuts_per_node: 16,
        timing: SynthTiming::default(),
    };
    let out = synthesize(&aig, &params).unwrap();
    out.mapping.validate(&out.aig, max_k).unwrap();
    assert_equiv(&aig, &out.aig);
}

#[rstest]
#[case("ctrl", 6, 5, 5)]
#[case("i2c", 6, 5, 5)]
#[case("int2float", 4, 4, 6)]
fn fpga_synthesize_dual_output_scores_shared_cells(
    #[case] design: &str,
    #[case] max_k: usize,
    #[case] sub_k: usize,
    #[case] pair_inputs: usize,
) {
    let aig = load_aig(design, 4);
    let params = FpgaSynthParams {
        arch: LutArch::dual_output(max_k, sub_k, 0.5, pair_inputs),
        ..FpgaSynthParams::balanced(max_k, 0)
    };
    let mut smallest = f32::INFINITY;
    for round in synthesize_rounds(&aig, &params).unwrap() {
        let out = round.output;
        out.mapping.validate(&out.aig, max_k).unwrap();
        assert_equiv(&aig, &out.aig);
        let luts = out.luts as f32;
        assert!(
            luts / 2.0 <= out.area && out.area < luts,
            "{luts} LUTs in {} cells",
            out.area
        );
        assert!(!round.accepted || out.area <= smallest);
        smallest = smallest.min(out.area);
    }
}

#[rstest]
#[case("ctrl", 4)]
#[case("i2c", 6)]
#[case("router", 4)]
fn fpga_synthesize_returns_last_accepted_round(#[case] design: &str, #[case] k: usize) {
    let aig = load_aig(design, k);
    let params = FpgaSynthParams::area(k);
    let rounds = synthesize_rounds(&aig, &params).unwrap();
    assert!(rounds[0].accepted);
    for round in &rounds {
        round.output.mapping.validate(&round.output.aig, k).unwrap();
        assert_equiv(&aig, &round.output.aig);
    }
    let last = &rounds.iter().rfind(|r| r.accepted).unwrap().output;
    let out = synthesize(&aig, &params).unwrap();
    assert_eq!(
        (out.luts, out.edges, out.depth),
        (last.luts, last.edges, last.depth)
    );
}

#[rstest]
#[case("ctrl", 4)]
#[case("router", 4)]
fn fpga_synthesize_each_round_streams_the_collected_rounds(#[case] design: &str, #[case] k: usize) {
    let aig = load_aig(design, k);
    let params = FpgaSynthParams::area(k);
    let mut streamed = Vec::new();
    synthesize_each_round(&aig, &params, |r| streamed.push(r)).unwrap();
    let key = |r: &SynthRound| {
        let o = &r.output;
        (
            r.accepted,
            o.luts,
            o.edges,
            o.depth,
            o.area.to_bits(),
            o.delay.to_bits(),
            o.mapping.clone(),
        )
    };
    let collected = synthesize_rounds(&aig, &params).unwrap();
    assert_eq!(
        streamed.iter().map(key).collect::<Vec<_>>(),
        collected.iter().map(key).collect::<Vec<_>>()
    );
}

fn flut5_arch() -> LutArch {
    let pins = [0.65, 0.65, 0.70, 0.70, 0.75];
    let entries = (1..=pins.len())
        .map(|k| LutEntry {
            area: 1.0,
            pin_delays: PinDelays::PerPin(pins[..k].to_vec()),
        })
        .collect();
    LutArch {
        max_lut_size: pins.len(),
        fracturable: None,
        library: Some(LutLibrary::from_entries(entries).unwrap()),
    }
}

fn alternating_arrivals(aig: &Aig) -> SynthTiming {
    SynthTiming {
        ci_arrivals: CiArrivals::PerCi(
            (0..aig.cis().len())
                .map(|ci| if ci % 2 == 0 { 0.12 } else { 0.0 })
                .collect(),
        ),
        ..SynthTiming::default()
    }
}

#[rstest]
#[case("ctrl", LutArch::uniform(4), false)]
#[case("int2float", LutArch::uniform(6), false)]
#[case("router", flut5_arch(), true)]
#[case("i2c", flut5_arch(), true)]
#[case("ctrl", LutArch::fracturable(6, 5, 0.55), false)]
#[case("i2c", LutArch::dual_output(6, 5, 0.5, 5), false)]
fn synthesize_best_is_equivalent_and_smallest_within_its_bound(
    #[case] design: &str,
    #[case] arch: LutArch,
    #[case] timed: bool,
    #[values(DelayBound::Abc9Mfs, DelayBound::LeastDelay)] bound: DelayBound,
) {
    let aig = load_aig(design, 4);
    let timing = match timed {
        true => alternating_arrivals(&aig),
        false => SynthTiming::default(),
    };
    let synth = synthesize_best(&aig, &arch, &timing, bound).unwrap();
    for candidate in &synth.candidates {
        let output = &candidate.output;
        output
            .mapping
            .validate(&output.aig, arch.max_lut_size)
            .unwrap();
        assert_equiv(&aig, &output.aig);
    }
    let reference = match bound {
        DelayBound::Abc9Mfs => {
            synth
                .candidates
                .iter()
                .find(|c| c.recipe == Recipe::Abc9Mfs)
                .unwrap()
                .output
                .delay
        }
        DelayBound::LeastDelay => synth
            .candidates
            .iter()
            .map(|c| c.output.delay)
            .fold(f32::INFINITY, f32::min),
    };
    let best = &synth.best().output;
    assert!(
        best.delay <= reference + 1e-4,
        "delay {} > bound {reference}",
        best.delay
    );
    for candidate in synth
        .candidates
        .iter()
        .filter(|c| c.output.delay <= reference + 1e-4)
    {
        let output = &candidate.output;
        let smaller = output.area < best.area - 1e-4
            || ((output.area - best.area).abs() <= 1e-4
                && (output.luts, output.edges) < (best.luts, best.edges));
        assert!(
            !smaller,
            "{:?} is smaller than the chosen {:?}",
            candidate.recipe,
            synth.best().recipe
        );
    }
}

#[rstest]
fn and_free_aig_maps_to_no_luts_and_keeps_ci_arrivals(
    #[values(DelayBound::Abc9Mfs, DelayBound::LeastDelay)] bound: DelayBound,
) {
    let mut aig = Aig::new();
    let a = aig.add_ci();
    let b = aig.add_ci();
    aig.add_co(a);
    aig.add_co(!b);
    aig.add_co(Lit::TRUE);
    let timing = SynthTiming {
        ci_arrivals: CiArrivals::PerCi(vec![0.5, 0.2]),
        ..SynthTiming::default()
    };
    let params = FpgaSynthParams {
        timing: timing.clone(),
        ..FpgaSynthParams::area(4)
    };
    let engine = synthesize(&aig, &params).unwrap();
    let synth = synthesize_best(&aig, &LutArch::uniform(4), &timing, bound).unwrap();
    assert_eq!(synth.best().recipe, Recipe::Wires);
    for output in [&engine, &synth.best().output] {
        assert_eq!((output.luts, output.delay), (0, 0.5));
        assert_equiv(&aig, &output.aig);
    }
}

#[test]
fn synthesize_best_rejects_an_arrival_per_ci_mismatch() {
    let aig = load_aig("ctrl", 4);
    let timing = SynthTiming {
        ci_arrivals: CiArrivals::PerCi(vec![0.0; aig.cis().len() + 1]),
        ..SynthTiming::default()
    };
    let error =
        synthesize_best(&aig, &LutArch::uniform(4), &timing, DelayBound::LeastDelay).unwrap_err();
    assert!(
        matches!(error, FpgaSynthError::CiArrivals { .. }),
        "{error}"
    );
}

#[test]
#[ignore]
fn bench_epfl_qor() {
    use std::time::Instant;
    println!(
        "{:<12} {:>3} {:>10} {:>10} {:>8} {:>8} {:>8}",
        "design", "K", "ref_abc9", "fpga_area", "delta%", "depth", "time_ms"
    );
    for design in [
        "ctrl",
        "dec",
        "int2float",
        "router",
        "cavlc",
        "i2c",
        "priority",
        "picorv32",
    ] {
        for k in [4usize, 6usize] {
            let xaig_in = read_xaig(&fixture_bytes(design, k, "input.xaig"), None).unwrap();
            let xaig_ref = read_xaig(&fixture_bytes(design, k, "abc_output.aig"), None).unwrap();
            let ref_luts = xaig_ref.mapping.as_ref().map_or(0, |m| m.luts.len());
            let t0 = Instant::now();
            let out = synthesize(xaig_in.design.aig(), &FpgaSynthParams::area(k)).unwrap();
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            out.mapping.validate(&out.aig, k).unwrap();
            let delta = if ref_luts > 0 {
                (out.luts as f64 - ref_luts as f64) * 100.0 / ref_luts as f64
            } else {
                0.0
            };
            println!(
                "{:<12} {:>3} {:>10} {:>10} {:>+7.1}% {:>8} {:>8.1}",
                design, k, ref_luts, out.luts, delta, out.depth, ms
            );
        }
    }
}

fn at(x: f32) -> Position {
    Position { x, y: 0.0 }
}

#[rstest]
fn wires_of_one_length_map_as_a_uniform_delay(
    #[values("ctrl", "int2float", "i2c")] design: &str,
    #[values(
        FpgaSynthParams::area(6),
        FpgaSynthParams::balanced(6, 0),
        FpgaSynthParams::delay(6)
    )]
    params: FpgaSynthParams,
) {
    let aig = load_aig(design, 4);
    let with_wires = |wires: WireDelay| {
        let params = FpgaSynthParams {
            timing: SynthTiming {
                wires,
                ..alternating_arrivals(&aig)
            },
            ..params.clone()
        };
        synthesize(&aig, &params).unwrap()
    };
    let uniform = with_wires(WireDelay::Uniform(0.5));
    let placed = with_wires(WireDelay::Placed(PlacedWires {
        cis: vec![at(2.0); aig.cis().len()],
        cos: vec![at(2.0); aig.cos().len()],
        anchors: Vec::new(),
        delay: DistanceTable::new(vec![vec![0.5]]).unwrap(),
    }));
    assert_eq!(placed.mapping, uniform.mapping);
    let co_wire = placed.delay - uniform.delay;
    assert!((co_wire - 0.5).abs() <= 1e-4, "CO wire of {co_wire}");
}

#[rstest]
fn a_far_ci_enters_the_last_lut(#[values(0, 1, 2, 3, 4, 5, 6, 7)] far: usize) {
    let mut aig = Aig::new();
    let mut layer: Vec<Lit> = (0..8).map(|_| aig.add_ci()).collect();
    while layer.len() > 1 {
        layer = layer.chunks(2).map(|p| aig.add_and(p[0], p[1])).collect();
    }
    aig.add_co(layer[0]);
    let params = FpgaSynthParams {
        timing: SynthTiming {
            wires: WireDelay::Placed(PlacedWires {
                cis: (0..8)
                    .map(|ci| at(if ci == far { 9.0 } else { 0.0 }))
                    .collect(),
                cos: vec![at(0.0)],
                anchors: Vec::new(),
                delay: DistanceTable::new((0..10).map(|dx| vec![dx as f32]).collect()).unwrap(),
            }),
            ..SynthTiming::default()
        },
        ..FpgaSynthParams::delay(4)
    };
    let output = synthesize(&aig, &params).unwrap();
    assert_equiv(&aig, &output.aig);
    assert!(
        (output.delay - 10.0).abs() <= 1e-3,
        "one LUT and 9 tiles of wire take 10, not {}",
        output.delay
    );
}

#[rstest]
#[case(1, 1, None, 9.0, "give one position per CI")]
#[case(2, 2, None, 9.0, "give one position per CO")]
#[case(2, 1, Some(1), 9.0, "anchor the root of a placed LUT")]
#[case(2, 1, None, 10.0, "extend the table")]
#[case(2, 1, None, f32::NAN, "not finite")]
fn synthesize_rejects_a_placement_that_does_not_fit(
    #[case] cis: usize,
    #[case] cos: usize,
    #[case] anchor: Option<usize>,
    #[case] far: f32,
    #[case] message: &str,
) {
    let mut aig = Aig::new();
    let (a, b) = (aig.add_ci(), aig.add_ci());
    let and = aig.add_and(a, b);
    aig.add_co(and);
    let mut ci_positions = vec![at(0.0); cis];
    ci_positions[0] = at(far);
    let params = FpgaSynthParams {
        timing: SynthTiming {
            wires: WireDelay::Placed(PlacedWires {
                cis: ci_positions,
                cos: vec![at(0.0); cos],
                anchors: anchor
                    .map(|var| (Var::from_index(var), at(0.0)))
                    .into_iter()
                    .collect(),
                delay: DistanceTable::new(vec![vec![0.0]; 10]).unwrap(),
            }),
            ..SynthTiming::default()
        },
        ..FpgaSynthParams::delay(4)
    };
    let error = synthesize(&aig, &params).unwrap_err();
    assert!(error.to_string().contains(message), "{error}");
}
