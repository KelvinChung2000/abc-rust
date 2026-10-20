# Phase 1: Yosys drop-in LUT mapping implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust binary `abc-rust` that Yosys 0.68 runs through `abc9 -exe <abc-rust> -script +&if,-v`, which reads the XAIG handoff, maps it to K-input LUTs with priority cuts and returns an `output.aig` that Yosys reintegrates and `equiv_opt -assert` proves equivalent.

**Architecture:** One library crate with a thin binary. The AIG is an index-based arena whose variable numbering equals the AIGER file numbering, so a mapping read from or written to a file needs no translation table. Commands parsed from ABC's script syntax lower into a typed `Command` enum that a `Session` executes; the mapper is a pure function from AIG, LUT library and arrival times to a `LutMapping`, which is validated before every write.

**Tech Stack:** Rust 2024 edition (rustc 1.91.1), `thiserror`, `clap` (derive), `tempfile`, `rustc-hash`; dev-dependencies `rstest`, `tempfile`. External tools for tests only: Yosys 0.68 (git `38e001a`) and its bundled `yosys-abc`, both on `PATH`.

**Spec:** `docs/superpowers/specs/2026-10-19-abc-rust-design.md`

## Global Constraints

- The only phase gate is equivalence; QoR is measured and reported, never asserted.
- No fallbacks. A pass that cannot run is an error naming the condition, and the process exits non-zero.
- Unsupported commands and flags are errors whose message names the command and the phase that adds it (for example "`&dch` is not implemented; it arrives in phase 4").
- The reference ABC binary is the `yosys-abc` bundled with Yosys 0.68 (git `38e001a`).
- Port the published algorithm (priority cuts, Mishchenko et al., ICCAD 2007), not ABC's control flow. Bit-exact agreement with ABC is not a goal.
- Tests are parameterised with `rstest`; a new design or K is a new `#[case]`, not a new function.
- External tools invoked by tests (`yosys`, `yosys-abc`) are required. A missing tool fails the test with a message naming the tool; it never skips.
- Work happens on a branch `phase1-lut-mapping` cut from `master`. Commit steps run only once the user has agreed to commits for this execution.
- The readable script format (spec, "Architecture as decided") is deferred to phase 2, so its syntax is designed with two passes in view.
- Of the spec's reference flows, phase 1 runs the generic K=4 and K=6 flows through the fast script `&if -v` only. The Xilinx `-dff` flow needs boxes and starts in phase 6.
- Tests that read fixtures are integration tests under `tests/` using `tests/common`; unit tests inside `src/` build their AIGs by hand.
- Constant fanins follow one rule. `Var::CONST` is never a LUT leaf. The mapper gives a constant fanin the empty cut. `validate`'s DFS treats `Var::CONST` as a terminal rather than an escape. The reader drops leaf 0 in an `m` section, as Yosys does (`aigerparse.cc`, `nodeID == 0`), and the writer never emits it.

## Review Focus

1. A run that fails after `&write` leaves `output.aig` on disk; Yosys then only warns (`abc9_exe.cc:339-344`) and reintegrates a stale result. Expected: every file the run wrote is deleted before the non-zero exit, so Yosys reports an error. Test in Task 9 and Task 10.
2. COs that are constant, a CI, a complemented CI, or a complemented AND shared by two COs. Expected: written unchanged as CO literals, no inverter LUTs, Yosys reintegration equivalent. Fixture `edge_cases` in Task 2, tests in Task 5 and Task 10.
3. An AND written with `rhs0 < rhs1` or out of topological order. Expected: the writer always emits `lhs > rhs0 >= rhs1` with ANDs numbered after all CIs, so Yosys `read_aiger` accepts it. Test in Task 5.
4. An `i` section whose length is not `4 * pi_num`, or an `h` section with `boxNum > 0` or counts that disagree with the header. Expected: a reader error naming the section and both numbers. Test in Task 4.
5. A LUT library with a gap in sizes, a size line out of order, or decreasing pin delays. Expected: a parse error naming the line. Test in Task 6.

---

## File structure

```
Cargo.toml
src/lib.rs                  module declarations only
src/aig.rs                  Var, Lit, Node, Aig arena
src/map/mod.rs              re-exports
src/map/mapping.rs          Lut, LutMapping, validate, MappingStats
src/map/cuts.rs             Cut and cut merging
src/map/lut_map.rs          MapLutParams, map_luts
src/io/mod.rs               re-exports
src/io/aiger.rs             read_xaig, write_mapped_aiger, Hierarchy, Xaig
src/io/lut_library.rs       LutLibrary
src/io/box_library.rs       BoxLibrary
src/script/mod.rs           re-exports
src/script/command.rs       Command enum
src/script/abc_compat.rs    parse_abc_script
src/script/session.rs       Session
src/main.rs                 CLI: -s -f <script>
src/bin/qor_report.rs       QoR comparison against yosys-abc
scripts/gen_fixtures.sh     regenerates tests/fixtures from tests/designs
tests/designs/              vendored Verilog plus licences
tests/fixtures/<design>_k<K>/  lutdefs.txt, input.box, input.xaig, abc_output.aig, abc.script
tests/common/mod.rs         fixture paths and bytes, tool lookup
tests/io_aiger.rs           reader and writer tests on fixtures
tests/io_libraries.rs       box library test on a fixture
tests/map_luts.rs           mapper tests on fixtures
tests/script.rs             parsing the fixture abc.script
tests/yosys_e2e.rs          Yosys equiv_opt and yosys-abc &cec checks
docs/qor/phase1.md          generated QoR table
```

---

### Task 1: Crate and AIG arena

**Files:**
- Create: `Cargo.toml`, `src/lib.rs`, `src/aig.rs`
- Test: unit tests in `src/aig.rs`

**Interfaces:**
- Produces:
  - `pub struct Var(u32)` with `Var::CONST: Var` (index 0), `fn index(self) -> usize`, `fn from_index(usize) -> Var`. Derives `Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug`.
  - `pub struct Lit(u32)` encoding `2 * var + complement`, with `Lit::FALSE`, `Lit::TRUE`, `fn new(var: Var, complemented: bool) -> Lit`, `fn var(self) -> Var`, `fn is_complemented(self) -> bool`, `fn raw(self) -> u32`, `fn from_raw(u32) -> Lit`, `impl Not for Lit`. Same derives.
  - `pub enum Node { Const, Ci { position: usize }, And { fanin0: Lit, fanin1: Lit } }`
  - `pub struct Aig` with `fn new() -> Aig`, `fn add_ci(&mut self) -> Lit`, `fn add_and(&mut self, fanin0: Lit, fanin1: Lit) -> Lit`, `fn add_co(&mut self, driver: Lit)`, `fn node(&self, var: Var) -> Node`, `fn num_vars(&self) -> usize` (including the constant), `fn num_ands(&self) -> usize`, `fn cis(&self) -> &[Var]`, `fn cos(&self) -> &[Lit]`, `fn and_vars(&self) -> impl Iterator<Item = Var>` in ascending order, `fn fanout_counts(&self) -> Vec<u32>` indexed by var, counting references from AND fanins and from COs.

`add_and` performs no simplification and no structural hashing; it panics if either fanin's var does not yet exist, which keeps every AND's var greater than its fanins' vars. Storage is struct-of-arrays: one `Vec<Lit>` per fanin plus a `Vec<NodeKind>`. Structural hashing arrives with `opt/dar` in phase 2.

- [ ] **Step 1: Create `Cargo.toml`** with package `abc-rust`, edition 2024, library name `abc_rust`, binaries `abc-rust` (`src/main.rs`) and `qor-report` (`src/bin/qor_report.rs`, created in Task 11), and the dependencies above. Create `src/lib.rs` declaring `pub mod aig;`.

- [ ] **Step 2: Write the failing tests**

```rust
#[rstest]
#[case(Var::from_index(0), false, 0)]
#[case(Var::from_index(0), true, 1)]
#[case(Var::from_index(5), false, 10)]
#[case(Var::from_index(5), true, 11)]
fn lit_encoding(#[case] var: Var, #[case] complemented: bool, #[case] raw: u32) {
    let lit = Lit::new(var, complemented);
    assert_eq!(lit.raw(), raw);
    assert_eq!(lit.var(), var);
    assert_eq!(lit.is_complemented(), complemented);
    assert_eq!((!lit).is_complemented(), !complemented);
}

#[test]
fn and_vars_follow_their_fanins() {
    let mut aig = Aig::new();
    let a = aig.add_ci();
    let b = aig.add_ci();
    let n = aig.add_and(a, !b);
    aig.add_co(!n);
    aig.add_co(n);
    assert_eq!(aig.num_vars(), 4);
    assert_eq!(aig.num_ands(), 1);
    assert_eq!(aig.node(n.var()), Node::And { fanin0: a, fanin1: !b });
    assert_eq!(aig.fanout_counts()[n.var().index()], 2);
}

#[test]
#[should_panic]
fn add_and_rejects_forward_reference() {
    let mut aig = Aig::new();
    aig.add_and(Lit::new(Var::from_index(7), false), Lit::TRUE);
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test --lib aig`
Expected: compile failure, `Var` and `Aig` not defined.

- [ ] **Step 4: Implement `src/aig.rs`** with the interfaces above.

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test --lib aig`
Expected: 6 passed.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock src/lib.rs src/aig.rs
git commit -m "feat(aig): add index-based AIG arena with literal encoding"
```

---

### Task 2: Test designs and Yosys-generated fixtures

**Files:**
- Create: `tests/designs/{ctrl,int2float,router,cavlc,dec,priority,i2c}.v` and `tests/designs/LICENSE.epfl` (from lsils/benchmarks `82d8cc6`, MIT), `tests/designs/picorv32.v` and `tests/designs/LICENSE.picorv32` (YosysHQ/picorv32 HEAD, ISC), `tests/designs/edge_cases.v`, `tests/designs/README.md`
- Create: `scripts/gen_fixtures.sh`, `tests/fixtures/<design>_k<K>/` for every design and K in {4, 6}
- Create: `tests/common/mod.rs`

**Interfaces:**
- Produces in `tests/common/mod.rs`:
  - `pub struct Design { pub name: &'static str, pub top: &'static str }`
  - `pub const DESIGNS: &[Design]` listing `ctrl/top`, `int2float/top`, `router/top`, `cavlc/top`, `dec/dec`, `priority/top`, `i2c/i2c`, `edge_cases/edge_cases`, `picorv32/picorv32`
  - `pub fn fixture_dir(design: &str, k: usize) -> PathBuf` under `env!("CARGO_MANIFEST_DIR")/tests/fixtures`
  - `pub fn fixture_bytes(design: &str, k: usize, file: &str) -> Vec<u8>` and `pub fn fixture_text(design: &str, k: usize, file: &str) -> String`
  - `pub fn require_tool(name: &str) -> PathBuf`, which panics with "`<name>` is required on PATH for this test" when absent

`edge_cases.v` is this module, which exercises a constant CO, a CI pass-through, a complemented CI, a complemented AND shared by two COs and an unused input:

```verilog
module edge_cases(input a, input b, input c, input unused,
                  output y0, output y1, output y2, output y3, output y4, output y5);
  assign y0 = 1'b0;
  assign y1 = a;
  assign y2 = ~a;
  assign y3 = ~(a & b);
  assign y4 = ~(a & b);
  assign y5 = a ^ b ^ c;
endmodule
```

`scripts/gen_fixtures.sh` runs, for each design and K, in a scratch directory:

```
yosys -q -p "read_verilog <design>.v; hierarchy -top <top>; synth -flatten -noabc;
             scratchpad -set abc9.nocleanup 1; scratchpad -set abc9.verify 0;
             abc9 -lut <K> -script +&if,-v"
```

and copies `lutdefs.txt`, `input.box`, `input.xaig`, `abc.script` and ABC's `output.aig` (renamed `abc_output.aig`) from the `_tmp_yosys-abc-*` directory into `tests/fixtures/<design>_k<K>/`. The script aborts if `yosys -V` does not report git sha `38e001a`. `tests/designs/README.md` records the source commits, licences and the Yosys sha.

- [ ] **Step 1: Vendor the designs and licences, write `edge_cases.v` and `README.md`.**

- [ ] **Step 2: Write and run `scripts/gen_fixtures.sh`**

Run: `bash scripts/gen_fixtures.sh`
Expected: 18 fixture directories, each with five files. `tests/fixtures/edge_cases_k6/input.xaig` begins with `aig 11 4 0 6 7`.

- [ ] **Step 3: Write `tests/common/mod.rs`.**

- [ ] **Step 4: Commit**

```bash
git add tests/designs tests/fixtures tests/common scripts/gen_fixtures.sh
git commit -m "test: vendor EPFL control designs and picorv32 with Yosys 0.68 abc9 fixtures"
```

---

### Task 3: LUT mapping type and validation

**Files:**
- Create: `src/map/mod.rs`, `src/map/mapping.rs`
- Modify: `src/lib.rs` (add `pub mod map;`)
- Test: unit tests in `src/map/mapping.rs`

**Interfaces:**
- Consumes: `Aig`, `Var`, `Lit`, `Node` from Task 1.
- Produces:
  - `pub struct Lut { pub root: Var, pub leaves: Vec<Var> }`
  - `pub struct LutMapping { pub luts: Vec<Lut> }`
  - `pub struct MappingStats { pub lut_count: usize, pub edge_count: usize, pub levels: u32, pub size_histogram: Vec<usize> }`, where `size_histogram[n]` counts LUTs with `n` leaves and `levels` is the longest chain of LUTs from a CI to a CO (ABC's `lev`)
  - `pub enum MappingError` (thiserror) with variants `RootNotAnd { root: Var }`, `DuplicateRoot { root: Var }`, `TooManyLeaves { root: Var, leaves: usize, max: usize }`, `LeafNotDriven { root: Var, leaf: Var }`, `NotACut { root: Var, escaped_to: Var }`, `CoNotDriven { co: usize, driver: Var }`
  - `impl LutMapping { pub fn validate(&self, aig: &Aig, max_lut_size: usize) -> Result<(), MappingError>; pub fn stats(&self, aig: &Aig) -> MappingStats; pub fn max_leaves(&self) -> usize }`

`validate` checks, in this order: every root is an AND node, no root appears twice, no LUT exceeds `max_lut_size`, every leaf is a CI or another LUT's root (a leaf of `Var::CONST` is rejected as `LeafNotDriven`), the leaves form a cut of the root (a DFS from the root that stops at leaves and at `Var::CONST` reaches no CI without passing a leaf; the first CI reached is `escaped_to`), and every CO whose driver is an AND var is driven by a LUT root. COs driven by constants or CIs need no LUT.

- [ ] **Step 1: Write the failing tests.** Every case uses the same hand-built AIG: vars 1, 2 and 3 are CIs, var 4 is `1 & 2`, var 5 is `4 & 3` and the single CO is var 5.

```rust
#[rstest]
#[case::single_lut(vec![(5, vec![1, 2, 3])], 3, Ok(()))]
#[case::two_luts(vec![(4, vec![1, 2]), (5, vec![4, 3])], 3, Ok(()))]
#[case::co_not_driven(vec![(4, vec![1, 2])], 3, Err(MappingError::CoNotDriven { co: 0, driver: Var::from_index(5) }))]
#[case::leaf_not_driven(vec![(5, vec![4, 3])], 3, Err(MappingError::LeafNotDriven { root: Var::from_index(5), leaf: Var::from_index(4) }))]
#[case::not_a_cut(vec![(5, vec![1, 3])], 3, Err(MappingError::NotACut { root: Var::from_index(5), escaped_to: Var::from_index(2) }))]
#[case::too_many(vec![(5, vec![1, 2, 3])], 2, Err(MappingError::TooManyLeaves { root: Var::from_index(5), leaves: 3, max: 2 }))]
#[case::duplicate(vec![(5, vec![1, 2, 3]), (5, vec![4, 3])], 3, Err(MappingError::DuplicateRoot { root: Var::from_index(5) }))]
#[case::root_not_and(vec![(5, vec![1, 2, 3]), (3, vec![1])], 3, Err(MappingError::RootNotAnd { root: Var::from_index(3) }))]
#[case::const_leaf(vec![(5, vec![0, 1, 2, 3])], 4, Err(MappingError::LeafNotDriven { root: Var::from_index(5), leaf: Var::from_index(0) }))]
fn validate_cases(#[case] luts: Vec<(usize, Vec<usize>)>, #[case] max_lut_size: usize, #[case] expected: Result<(), MappingError>) { /* ... */ }
```

```rust
#[test]
fn stats_count_levels_and_edges() {
    // vars 1,2,3 CIs; 4 = 1&2; 5 = 4&3; CO = 5; LUTs (4,[1,2]) and (5,[4,3])
    let stats = mapping.stats(&aig);
    assert_eq!(stats.lut_count, 2);
    assert_eq!(stats.edge_count, 4);
    assert_eq!(stats.levels, 2);
    assert_eq!(stats.size_histogram[2], 2);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib map::mapping`
Expected: compile failure, `LutMapping` not defined.

- [ ] **Step 3: Implement `src/map/mapping.rs`.**

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib map::mapping`
Expected: all cases pass.

- [ ] **Step 5: Commit**

```bash
git add src/lib.rs src/map
git commit -m "feat(map): add LUT mapping type with cut validation and statistics"
```

---

### Task 4: XAIG reader

**Files:**
- Create: `src/io/mod.rs`, `src/io/aiger.rs`
- Modify: `src/lib.rs` (add `pub mod io;`)
- Test: `tests/io_aiger.rs`

**Interfaces:**
- Consumes: `Aig` (Task 1), `Lut`, `LutMapping` (Task 3).
- Produces:
  - `pub struct Hierarchy { pub ci_num: u32, pub co_num: u32, pub pi_num: u32, pub po_num: u32 }`
  - `pub struct Xaig { pub aig: Aig, pub hierarchy: Hierarchy, pub input_arrival: Vec<f32>, pub mapping: Option<LutMapping>, pub model_name: Option<String> }`
  - `pub enum AigerError` (thiserror), every variant carrying the byte offset
  - `pub fn read_xaig(bytes: &[u8]) -> Result<Xaig, AigerError>`

The file layout, taken from Yosys 0.68 output and `frontends/aiger/aigerparse.cc`, is:

| Part | Rule |
|---|---|
| Header | `aig M I L O A\n`. Only binary `aig`. `L > 0` is an error ("latches arrive as flop boxes in phase 6"). `M` must equal `I + A`. |
| Outputs | `O` decimal literals, one per line. |
| ANDs | Binary delta encoding (7-bit little-endian varints): `delta0 = lhs - rhs0`, `delta1 = rhs0 - rhs1`, `lhs = 2 * (I + 1 + i)`. Vars are kept exactly as numbered in the file. |
| Symbols | Lines starting `i`, `l`, `o` or `b` are skipped. |
| `c` | Required. One optional `\n` follows. |
| Sections | Each is a letter, a big-endian `u32` length, then the payload. |
| `h` | Required. Big-endian `u32`s: version (must be 1), ciNum, coNum, piNum, poNum, boxNum. Errors when `boxNum > 0` (phase 6), `ciNum != I`, `coNum != O`, `piNum != ciNum` or `poNum != coNum`. |
| `i` | Optional. Little-endian `f32` arrival per PI; length must equal `4 * piNum`. Absent means every arrival is 0.0, which is the format's meaning, not a default. |
| `m` | Optional. Big-endian `u32`s: lutNum, lutSize, then per LUT root var, leaf count, leaf vars. A leaf of 0 is a constant input and is dropped, per the constant-fanin rule. |
| `n` | Optional. The model name as raw bytes. |
| `a`, `r`, `s`, `o` | Error naming the section and phase 6. |
| Other bytes | End of sections. The rest is free comment text (Yosys writes `Generated by Yosys ...`, ABC writes its own) and is ignored. |

- [ ] **Step 1: Write the failing tests**

```rust
#[rstest]
#[case("edge_cases", 4, 4, 6, 7)]
#[case("edge_cases", 6, 4, 6, 7)]
#[case("ctrl", 6, 7, 26, 174)]
fn reads_fixture_header(#[case] design: &str, #[case] k: usize, #[case] cis: usize, #[case] cos: usize, #[case] ands: usize) {
    let x = read_xaig(&fixture_bytes(design, k, "input.xaig")).unwrap();
    assert_eq!((x.aig.cis().len(), x.aig.cos().len(), x.aig.num_ands()), (cis, cos, ands));
    assert_eq!(x.input_arrival.len(), cis);
    assert!(x.mapping.is_none());
}

#[test]
fn edge_case_co_literals_are_preserved() {
    let x = read_xaig(&fixture_bytes("edge_cases", 6, "input.xaig")).unwrap();
    let raw: Vec<u32> = x.aig.cos().iter().map(|l| l.raw()).collect();
    assert_eq!(raw, vec![0, 2, 3, 11, 11, 22]);
}

#[test]
fn reads_abc_mapping_section() {
    let x = read_xaig(&fixture_bytes("edge_cases", 6, "abc_output.aig")).unwrap();
    let m = x.mapping.unwrap();
    assert_eq!(m.luts.len(), 2);
    assert_eq!((m.luts[0].root.index(), m.luts[0].leaves.len()), (5, 2));
    assert_eq!((m.luts[1].root.index(), m.luts[1].leaves.len()), (11, 3));
    m.validate(&x.aig, 6).unwrap();
}

#[rstest]
#[case::arrival_length("i", 12)]
#[case::boxes("h_boxnum", 1)]
#[case::latches("header_l", 1)]
fn rejects_malformed(#[case] which: &str, #[case] value: u32) { /* mutate edge_cases_k6/input.xaig bytes: shrink the i payload to `value` bytes, set boxNum to `value`, or set the header L to `value`; assert read_xaig returns Err whose Display names the section and both numbers */ }
```

The `ctrl` counts (7 CIs, 26 COs, 174 ANDs) are the `&ps` line that Yosys 0.68's `yosys-abc` printed for this design during planning.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test io_aiger`
Expected: compile failure, `read_xaig` not defined.

- [ ] **Step 3: Implement `read_xaig`** in `src/io/aiger.rs` with the rules above.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test io_aiger`
Expected: all cases pass.

- [ ] **Step 5: Commit**

```bash
git add src/lib.rs src/io tests/io_aiger.rs
git commit -m "feat(io): read Yosys XAIG with h, i, m and n sections"
```

---

### Task 5: Mapped AIGER writer

**Files:**
- Modify: `src/io/aiger.rs`, `tests/io_aiger.rs`
- Test: `tests/io_aiger.rs`

**Interfaces:**
- Consumes: `Aig`, `Hierarchy`, `LutMapping`, `read_xaig`.
- Produces: `pub fn write_mapped_aiger(aig: &Aig, hierarchy: &Hierarchy, mapping: &LutMapping) -> Vec<u8>`. `Lut`, `LutMapping` and `Node` derive `PartialEq` and `Debug`.

The writer renumbers so that CIs are vars `1..=I` in `aig.cis()` order and ANDs follow in ascending var order. It emits `aig M I 0 O A`, the CO literals, then each AND with fanins ordered so that `lhs > rhs0 >= rhs1`. After that come `c`, the `h` section with version 1, the four counts and boxNum 0, and an `m` section in which lutSize is `mapping.max_leaves()`. Each LUT's leaves are written in the order stored in `Lut::leaves`. Nothing follows `m`, because Yosys's reader stops at the first unknown byte.

- [ ] **Step 1: Write the failing tests**

```rust
#[rstest]
#[case("edge_cases", 6)]
#[case("ctrl", 4)]
#[case("i2c", 6)]
fn round_trips_abc_output(#[case] design: &str, #[case] k: usize) {
    let abc = read_xaig(&fixture_bytes(design, k, "abc_output.aig")).unwrap();
    let mapping = abc.mapping.clone().unwrap();
    let bytes = write_mapped_aiger(&abc.aig, &abc.hierarchy, &mapping);
    let back = read_xaig(&bytes).unwrap();
    assert_eq!(back.aig.cos(), abc.aig.cos());
    assert_eq!(back.mapping.unwrap().luts.len(), mapping.luts.len());
}

#[test]
fn writer_orders_fanins_and_renumbers() {
    let mut aig = Aig::new();
    let a = aig.add_ci();                 // var 1
    let n = aig.add_and(a, !a);           // var 2, fanin0 raw 2 < fanin1 raw 3
    let b = aig.add_ci();                 // var 3, a CI after an AND
    aig.add_co(n);
    aig.add_co(b);
    let hierarchy = Hierarchy { ci_num: 2, co_num: 2, pi_num: 2, po_num: 2 };
    let mapping = LutMapping { luts: vec![Lut { root: n.var(), leaves: vec![a.var()] }] };
    let back = read_xaig(&write_mapped_aiger(&aig, &hierarchy, &mapping)).unwrap();
    assert_eq!(back.aig.cis(), &[Var::from_index(1), Var::from_index(2)]);
    assert_eq!(back.aig.node(Var::from_index(3)), Node::And { fanin0: Lit::from_raw(3), fanin1: Lit::from_raw(2) });
    assert_eq!(back.aig.cos().iter().map(|l| l.raw()).collect::<Vec<_>>(), vec![6, 4]);
    assert_eq!(back.mapping.unwrap().luts, vec![Lut { root: Var::from_index(3), leaves: vec![Var::from_index(1)] }]);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test io_aiger round_trips_abc_output`
Expected: compile failure, `write_mapped_aiger` not defined.

- [ ] **Step 3: Implement `write_mapped_aiger`.**

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test io_aiger`
Expected: all cases pass.

- [ ] **Step 5: Commit**

```bash
git add src/io/aiger.rs tests/io_aiger.rs
git commit -m "feat(io): write binary AIGER with h and m sections for Yosys"
```

---

### Task 6: LUT and box library readers

**Files:**
- Create: `src/io/lut_library.rs`, `src/io/box_library.rs`
- Test: unit tests in `src/io/lut_library.rs`, `tests/io_libraries.rs` for the fixture box file

**Interfaces:**
- Produces:
  - `pub enum PinDelays { Uniform(f32), PerPin(Vec<f32>) }`
  - `pub struct LutEntry { pub area: f32, pub pin_delays: PinDelays }`
  - `pub struct LutLibrary { entries: Vec<LutEntry> }` with `fn parse(text: &str) -> Result<LutLibrary, LibraryError>`, `fn max_lut_size(&self) -> usize`, `fn entry(&self, size: usize) -> &LutEntry` (panics outside `1..=max_lut_size`)
  - `pub struct BoxType { pub name: String, pub id: u32, pub whitebox: bool, pub input_count: usize, pub output_count: usize, pub delays: Vec<Option<u32>> }` with delays row-major as `[output][input]`, `None` for `-`
  - `pub struct BoxLibrary { pub boxes: Vec<BoxType> }` with `fn parse(text: &str) -> Result<BoxLibrary, LibraryError>`
  - `pub enum LibraryError` (thiserror), each variant carrying the 1-based line number

The LUT library grammar follows ABC's `If_LibLutReadString`. `#` starts a comment to end of line and blank lines are skipped. Each line is `k area d1 [d2 .. dk]`. `k` must equal the line's position among non-comment lines, so sizes are consecutive from 1; ABC only warns about this and abc-rust errors. One delay means uniform pins. `k` delays mean pin-dependent delays, which must be positive and non-decreasing. Any other count is an error. `max_lut_size` above 16 is an error, because `Cut` stores at most 16 leaves.

The box library grammar follows ABC's `If_LibBoxRead`. `#` comments run to end of line. A header line `name id whitebox input_count output_count` is followed by `input_count * output_count` tokens, each an integer or `-`, read across lines.

- [ ] **Step 1: Write the failing tests**

```rust
#[rstest]
#[case::yosys_k6("1 1.00 1.00\n2 1.00 1.00\n3 1.00 1.00\n4 1.00 1.00\n5 1.00 1.00\n6 1.00 1.00\n", Ok(6))]
#[case::per_pin("1 1 1\n2 1 1 2\n", Ok(2))]
#[case::gap("1 1 1\n3 1 1\n", Err(2))]
#[case::decreasing("1 1 1\n2 1 2 1\n", Err(2))]
#[case::wrong_count("1 1 1\n2 1 1 1 1\n", Err(2))]
#[case::comment_and_blank("# unit\n\n1 1 1\n2 1 1\n", Ok(2))]
fn lut_library_cases(#[case] text: &str, #[case] expected: Result<usize, usize>) { /* Ok(k) => max_lut_size == k; Err(line) => error reports that line */ }

#[test]
fn rejects_lut_size_above_cut_capacity() {
    let text: String = (1..=17).map(|k| format!("{k} 1 1\n")).collect();
    assert_eq!(LutLibrary::parse(&text).unwrap_err().line(), 17);
}

#[test]
fn parses_yosys_box_file() {
    let text = std::fs::read_to_string(fixture_dir("ctrl", 6).join("input.box")).unwrap();
    let lib = BoxLibrary::parse(&text).unwrap();
    assert_eq!(lib.boxes.len(), 3);
    assert_eq!((lib.boxes[0].name.as_str(), lib.boxes[0].id, lib.boxes[0].whitebox, lib.boxes[0].input_count, lib.boxes[0].output_count),
               ("$__DFF_P__$abc9_flop", 1, true, 3, 1));
    assert_eq!(lib.boxes[2].delays, vec![Some(0)]);
}
```

`LibraryError::line(&self) -> usize` returns the 1-based line, and the `Err(line)` cases compare against it.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib io::lut_library` and `cargo test --test io_libraries`
Expected: compile failure.

- [ ] **Step 3: Implement both parsers.**

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib io::lut_library` and `cargo test --test io_libraries`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/io tests/io_libraries.rs
git commit -m "feat(io): parse ABC LUT and box library files"
```

---

### Task 7: Priority cuts

**Files:**
- Create: `src/map/cuts.rs`
- Test: unit tests in `src/map/cuts.rs`

**Interfaces:**
- Consumes: `Var`.
- Produces:
  - `pub const MAX_CUT_SIZE: usize = 16;`
  - `pub struct Cut { leaves: [Var; MAX_CUT_SIZE], len: u8, signature: u64 }` with `fn trivial(var: Var) -> Cut`, `fn leaves(&self) -> &[Var]` (sorted ascending, no duplicates), `fn len(&self) -> usize`, `fn merge(&self, other: &Cut, max_size: usize) -> Option<Cut>`, `fn dominates(&self, other: &Cut) -> bool` (self's leaves are a subset of other's)

`signature` is the OR of `1 << (var.index() % 64)` over the leaves. `merge` returns `None` early when `(a.signature | b.signature).count_ones() > max_size`, then merges the sorted leaf lists.

- [ ] **Step 1: Write the failing tests**

```rust
#[rstest]
#[case(&[1, 2], &[2, 3], 3, Some(vec![1, 2, 3]))]
#[case(&[1, 2], &[3, 4], 3, None)]
#[case(&[1], &[1], 1, Some(vec![1]))]
#[case(&[1, 5, 9], &[2, 5], 4, Some(vec![1, 2, 5, 9]))]
fn merge_cases(#[case] a: &[usize], #[case] b: &[usize], #[case] max: usize, #[case] expected: Option<Vec<usize>>) { /* ... */ }

#[rstest]
#[case(&[1, 2], &[1, 2, 3], true)]
#[case(&[1, 4], &[1, 2, 3], false)]
fn dominance(#[case] a: &[usize], #[case] b: &[usize], #[case] expected: bool) { /* ... */ }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib map::cuts`
Expected: compile failure.

- [ ] **Step 3: Implement `src/map/cuts.rs`.**

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib map::cuts`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/map/cuts.rs src/map/mod.rs
git commit -m "feat(map): add bounded cuts with signature-filtered merging"
```

---

### Task 8: LUT mapper

**Files:**
- Create: `src/map/lut_map.rs`
- Test: `tests/map_luts.rs`

**Interfaces:**
- Consumes: `Aig`, `LutLibrary`, `PinDelays`, `Cut`, `LutMapping`, `MappingStats`.
- Produces:
  - `pub struct MapLutParams { pub wire_delay: f32, pub delay_target: Option<f32>, pub cuts_per_node: usize, pub area_flow_iterations: u32, pub exact_area_iterations: u32, pub edge_recovery: bool }`. `Default` gives `0.0, None, 8, 1, 2, true`, which are ABC's `Gia_ManSetIfParsDefault` values.
  - `pub enum MapError` (thiserror) with `DelayTargetUnreachable { target: f32, achievable: f32 }`
  - `pub fn map_luts(aig: &Aig, library: &LutLibrary, input_arrival: &[f32], params: &MapLutParams) -> Result<LutMapping, MapError>`

The algorithm is priority-cut mapping. Every pass visits AND vars in ascending order, so each node's fanins are processed before it. Each pass computes the node's candidate cuts as the pairwise merges of its fanins' stored cuts, where each fanin's set holds its trivial cut plus its stored priority cuts. Dominated candidates are dropped, the candidates are ranked by the pass's key, and the best `cuts_per_node` are stored with the first as the node's representative. Leaves are bounded by `library.max_lut_size()`. A constant fanin contributes the empty cut, so a node `x & 1` takes `x`'s cuts unchanged.

| Pass | Ranking key, ascending | Constraint |
|---|---|---|
| delay | arrival, leaf count, area flow, edge flow if `edge_recovery` (ABC `If_ManSortCompare`, `SortMode == 0`, in `map/if/ifCut.c`) | none |
| area flow (`area_flow_iterations` times) | area flow, edge flow if `edge_recovery`, arrival | arrival <= required |
| exact area (`exact_area_iterations` times) | exact local area, exact local edges if `edge_recovery`, arrival | arrival <= required |

The delay model sorts a cut's leaves by arrival, latest first. With `PinDelays::PerPin(d)` the cut arrives at `max_i(arrival(leaf_i) + d[i])`; with `Uniform(d)` at `max(arrival) + d`. `wire_delay` is added once per LUT, and CI arrival comes from `input_arrival`.

Required times are set after each pass. Every CO driver must arrive by `delay_target`, or by the best achievable CO arrival from the delay pass when `delay_target` is `None`. They then propagate backwards through the current representatives. A `delay_target` below the achievable delay returns `DelayTargetUnreachable`; ABC warns and continues, and abc-rust fails loudly.

Area flow is `area(cut) + sum over leaves of flow(leaf) / max(1, refs(leaf))`, where `refs` is the AIG fanout count before the first area pass and the current mapping's reference count afterwards. Edge flow is the same quantity with the leaf count in place of `area`. Exact local area takes the representative's MFFC under current reference counts: dereference the node's current cut, reference the candidate and record the area added, then restore.

The final mapping holds the representatives reachable from AND-driven COs. Each LUT's leaves are stored in pin order: latest-arriving leaf first, ties broken by ascending var. `fPreprocess` and `fExpRed` from ABC are not implemented in phase 1, and the QoR table lists them as the known gap.

- [ ] **Step 1: Write the failing tests**

```rust
#[rstest]
#[case("edge_cases", 4)] #[case("edge_cases", 6)]
#[case("ctrl", 4)] #[case("ctrl", 6)]
#[case("router", 6)] #[case("cavlc", 6)] #[case("i2c", 4)] #[case("i2c", 6)]
fn mapping_on_fixtures_is_valid(#[case] design: &str, #[case] k: usize) {
    let x = read_xaig(&fixture_bytes(design, k, "input.xaig")).unwrap();
    let lib = LutLibrary::parse(&fixture_text(design, k, "lutdefs.txt")).unwrap();
    let m = map_luts(&x.aig, &lib, &x.input_arrival, &MapLutParams::default()).unwrap();
    m.validate(&x.aig, k).unwrap();
}

#[test]
fn edge_cases_k6_needs_two_luts_one_level() {
    // edge_cases_k6: y3 = y4 = ~(a & b) and y5 = a ^ b ^ c; the optimum is 2 LUTs at 1 level
    let stats = m.stats(&x.aig);
    assert_eq!((stats.lut_count, stats.levels), (2, 1));
}

#[test]
fn constant_fanin_is_never_a_leaf() {
    // hand-built: CIs a, b; n = a & TRUE; m = n & b; CO = m
    let m = map_luts(&aig, &LutLibrary::parse("1 1 1\n2 1 1\n").unwrap(), &[0.0, 0.0], &MapLutParams::default()).unwrap();
    m.validate(&aig, 2).unwrap();
    assert!(m.luts.iter().all(|lut| !lut.leaves.contains(&Var::CONST)));
}

#[test]
fn unreachable_delay_target_is_an_error() {
    // edge_cases_k6 with unit delays: the best achievable CO arrival is 1.0
    let params = MapLutParams { delay_target: Some(0.5), ..MapLutParams::default() };
    assert!(matches!(map_luts(&x.aig, &lib, &x.input_arrival, &params),
                     Err(MapError::DelayTargetUnreachable { achievable, .. }) if achievable == 1.0));
}
```

No test compares LUT count or depth with ABC, because the spec makes QoR a report rather than a gate. Task 11 reports the comparison.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test map_luts`
Expected: compile failure.

- [ ] **Step 3: Implement `map_luts`.**

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test map_luts`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/map/lut_map.rs src/map/mod.rs tests/map_luts.rs
git commit -m "feat(map): add priority-cut LUT mapper with area flow and exact area recovery"
```

---

### Task 9: Commands, ABC script parser and session

**Files:**
- Create: `src/script/mod.rs`, `src/script/command.rs`, `src/script/abc_compat.rs`, `src/script/session.rs`
- Modify: `src/lib.rs` (add `pub mod script;`)
- Test: unit tests in `abc_compat.rs`, `tests/script.rs` for the fixture script and the session

**Interfaces:**
- Consumes: everything above.
- Produces:
  - `pub enum Command { Echo(String), Time, ReadLut(PathBuf), ReadBox(PathBuf), ReadXaig(PathBuf), PrintStats { mapping: bool }, MapLuts(MapLutParams), WriteAiger(PathBuf) }`
  - `pub enum ScriptError` (thiserror) with `UnsupportedCommand { name: String, phase: u8 }`, `UnknownCommand { name: String }`, `UnsupportedFlag { command: String, flag: String }`, `MissingArgument { command: String }`, `InvalidNumber { command: String, flag: String, value: String }`
  - `pub fn parse_abc_script(text: &str) -> Result<Vec<Command>, ScriptError>`
  - `pub enum SessionError` (thiserror) wrapping `AigerError`, `LibraryError`, `MapError`, `MappingError`, `std::io::Error` with the path, plus `NoDesign`, `NoLutLibrary`, `NoMapping`
  - `pub struct Session` with `fn new() -> Session`, `fn run(&mut self, command: &Command, out: &mut dyn std::io::Write) -> Result<(), SessionError>`, `fn written_files(&self) -> &[PathBuf]`

The grammar has the following rules.

1. Commands are separated by `;` and newlines, both outside double quotes.
2. Tokens are whitespace-separated, and a double-quoted token has its quotes removed.
3. `echo` takes the raw rest of its command as text.
4. Paths are used as given, so a relative path resolves against the process working directory, which is Yosys's working directory.

The supported commands and flags are below. Any other flag on a supported command is `UnsupportedFlag`.

| Script | Command |
|---|---|
| `echo <text>` | `Echo` |
| `time` | `Time` |
| `read_lut <path>` | `ReadLut` |
| `read_box <path>` | `ReadBox` |
| `&read <path>` | `ReadXaig` |
| `&ps` and `&ps -l` | `PrintStats { mapping: false }` and `PrintStats { mapping: true }` |
| `&if [-W <f>] [-D <f>] [-v]` | `MapLuts`; `-v` is accepted and ignored because it only controls ABC's verbosity |
| `&write -n <path>` | `WriteAiger` |

Recognised but unsupported commands are `&scorr` (phase 6), `&sweep` (3), `&dc2` (2), `&dch` (4), `&mfs` (5) and `&verify` (3). Flags `-R` and `-a` on `&if` are `UnsupportedFlag`.

`Session::run` for `WriteAiger` fails with `NoMapping` if no mapping is held. Otherwise it validates the mapping against the design and the library's `max_lut_size`, writes through `tempfile::NamedTempFile::new_in(parent)` followed by `persist(path)`, and records the path. `PrintStats { mapping: true }` prints `Mapping (K=<max leaves>) : lut = <n> edge = <e> lev = <l>`. `PrintStats { mapping: false }` prints `i/o = <I>/<O> and = <A>`. `Time` prints `elapse: <s> seconds` since `Session::new`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn parses_yosys_fast_script() {
    let text = std::fs::read_to_string(fixture_dir("ctrl", 6).join("abc.script")).unwrap();
    let cmds = parse_abc_script(&text).unwrap();
    // read_lut, read_box, &read, &ps, &if -v, &ps -l, &write -n, plus echo lines, then time
    assert_eq!(cmds.iter().filter(|c| matches!(c, Command::MapLuts(_))).count(), 1);
    assert!(matches!(cmds.last(), Some(Command::Time)));
}

#[rstest]
#[case("&if -W 300 -D 2000 -v", Ok(MapLutParams { wire_delay: 300.0, delay_target: Some(2000.0), ..MapLutParams::default() }))]
#[case("&if -R 10", Err(ScriptError::UnsupportedFlag { command: "&if".into(), flag: "-R".into() }))]
#[case("&dch -f -r", Err(ScriptError::UnsupportedCommand { name: "&dch".into(), phase: 4 }))]
#[case("&verify", Err(ScriptError::UnsupportedCommand { name: "&verify".into(), phase: 3 }))]
#[case("strash", Err(ScriptError::UnknownCommand { name: "strash".into() }))]
fn if_and_unsupported_cases(#[case] text: &str, #[case] expected: Result<MapLutParams, ScriptError>) { /* ... */ }

#[test]
fn quoted_path_and_echo() {
    let cmds = parse_abc_script("echo + read_box \"/a b/x.box\";\nread_box \"/a b/x.box\"").unwrap();
    assert_eq!(cmds, vec![Command::Echo("+ read_box \"/a b/x.box\"".into()), Command::ReadBox("/a b/x.box".into())]);
}

#[test]
fn write_without_mapping_fails_and_writes_nothing() {
    let mut s = Session::new();
    s.run(&Command::ReadXaig(fixture_dir("ctrl", 6).join("input.xaig")), &mut std::io::sink()).unwrap();
    let out = tempfile::tempdir().unwrap();
    let err = s.run(&Command::WriteAiger(out.path().join("output.aig")), &mut std::io::sink()).unwrap_err();
    assert!(matches!(err, SessionError::NoMapping));
    assert!(!out.path().join("output.aig").exists());
}
```

`Command` and `MapLutParams` derive `PartialEq` and `Debug` for these assertions.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib script` and `cargo test --test script`
Expected: compile failure.

- [ ] **Step 3: Implement `src/script/`.**

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib script` and `cargo test --test script`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/lib.rs src/script tests/script.rs
git commit -m "feat(script): parse Yosys abc9 fast script into typed commands and run them"
```

---

### Task 10: CLI binary and Yosys end-to-end tests

**Files:**
- Create: `src/main.rs`, `tests/yosys_e2e.rs`
- Test: `tests/yosys_e2e.rs`

**Interfaces:**
- Consumes: `parse_abc_script`, `Session`, `tests/common`.
- Produces: binary `abc-rust` accepting `-s` (accepted and ignored; ABC uses it to skip its resource file) and `-f <script>`. Any other argument is a clap error.

`main` parses the whole script before running anything, so a script with an unsupported command writes no file. It runs commands in order, writing command output to stdout. On the first error it deletes every path in `session.written_files()`, prints `Error: <error>` to stderr and exits with code 1. Yosys captures both streams through `2>&1`.

- [ ] **Step 1: Write the failing tests**

```rust
#[rstest]
fn yosys_equiv_opt_proves_mapping(
    #[values("ctrl", "int2float", "router", "cavlc", "dec", "priority", "i2c", "edge_cases")] design: &str,
    #[values(4, 6)] k: usize,
) {
    // in a tempdir cwd:
    // read_verilog tests/designs/<design>.v; hierarchy -top <top>; synth -flatten -noabc;
    // scratchpad -set abc9.verify 0; scratchpad -set abc9.nocleanup 1;
    // equiv_opt -assert abc9 -lut <k> -exe <CARGO_BIN_EXE_abc-rust> -script +&if,-v
    // assert yosys exit 0 and log contains "Equivalence successfully proven!"
    // then for the kept _tmp_yosys-abc-* dir run
    //   yosys-abc -q "&read input.xaig; &cec output.aig"
    // and assert stdout contains "Networks are equivalent"
}

#[test]
#[ignore = "picorv32 equiv_opt takes about 95 s"]
fn yosys_equiv_opt_picorv32() { /* same body, design picorv32, k in 4 and 6 */ }

#[test]
fn unsupported_verify_makes_yosys_fail() {
    // design ctrl, K=6, abc9.verify left at its default, so the script ends with &verify;
    // abc-rust rejects the script before running any command, so no output.aig exists;
    // assert yosys exits non-zero and its log contains "ABC: execution of command"
}

#[test]
fn runtime_failure_removes_written_output() {
    // script: read_lut, &read, &if, &write -n out/output.aig, read_lut <missing path>
    // run abc-rust -s -f script directly; assert exit code 1, stderr starts with "Error:",
    // and out/output.aig does not exist
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test yosys_e2e`
Expected: compile failure, binary `abc-rust` not found.

- [ ] **Step 3: Implement `src/main.rs`.**

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test yosys_e2e`
Expected: 16 parameterised cases and both failure tests pass, 1 ignored.

Run: `cargo test --test yosys_e2e -- --ignored`
Expected: picorv32 passes at K=4 and K=6.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs tests/yosys_e2e.rs
git commit -m "feat: add abc-rust CLI compatible with Yosys abc9 -exe"
```

---

### Task 11: QoR report

**Files:**
- Create: `src/bin/qor_report.rs`, `docs/qor/phase1.md`

**Interfaces:**
- Consumes: `read_xaig`, `LutMapping::stats`, `tests/fixtures`.
- Produces: binary `qor-report`. It takes `--fixtures <dir>` and `--abc <path to yosys-abc>` and prints a Markdown table to stdout.

For each fixture directory, `qor-report` writes one script into a fresh temporary directory:

```
read_lut <fixture>/lutdefs.txt; read_box <fixture>/input.box; &read <fixture>/input.xaig; &ps; &if -v; &ps -l; &write -n <tmp>/<tool>.aig
```

It runs that script through both `yosys-abc -s -f` and `abc-rust -s -f`, timing each, and reads both outputs with `read_xaig`. It prints one row per fixture with columns design, K, ABC LUTs, ABC levels, ABC edges, ABC seconds, abc-rust LUTs, abc-rust levels, abc-rust edges, abc-rust seconds and LUT ratio. Before printing, it validates each mapping and fails on an invalid one.

Under the table, `docs/qor/phase1.md` records the Yosys sha, the SHA-256 of the `yosys-abc` binary and the known gap: `fPreprocess` and `fExpRed` are not implemented. The ABC rows for picorv32 must reproduce 3856 LUTs at 12 levels for K=4 and 2131 at 8 for K=6, as measured during planning with Yosys 0.68 and its `yosys-abc`. Different numbers mean the fixture or the oracle has drifted, so investigate before recording anything.

- [ ] **Step 1: Implement `src/bin/qor_report.rs`.**

- [ ] **Step 2: Generate the report**

Run: `cargo run --release --bin qor-report -- --fixtures tests/fixtures --abc "$(command -v yosys-abc)" > docs/qor/phase1.md.table`, then assemble `docs/qor/phase1.md` from the table and the header lines above.
Expected: 18 rows. The picorv32 ABC rows show 3856/12 and 2131/8.

- [ ] **Step 3: Commit**

```bash
git add src/bin/qor_report.rs docs/qor/phase1.md
git commit -m "docs(qor): add phase 1 QoR comparison against yosys-abc"
```
