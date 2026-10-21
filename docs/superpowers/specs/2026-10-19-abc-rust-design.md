# abc-rust design

abc-rust reimplements in Rust the part of ABC that Yosys's `abc9` pass drives for FPGA LUT mapping. The section on intent states why the rewrite exists, then the goals, non-goals and anti-goals bound its scope. The integration contract fixes the files and invocation Yosys uses, and the reference flows give the ABC results the rewrite is measured against. The pass inventory maps each ABC command to its source and dependencies, then the architecture section records the decisions already made. Verification and benchmarking describe how correctness and QoR are established, the phasing section orders the work, and finally the last two sections list what is left to the builder and what remains open.

## Intent

ABC's C source is hard to read and hard to extend. A new pass touches global frame state (`Abc_Frame_t`), several overlapping network types (`Abc_Ntk_t`, `Aig_Man_t`, `Gia_Man_t`) and conversion code between them. abc-rust exists so that synthesis and mapping research can be done in a typed codebase where adding a pass is a local change. Two research directions motivate the IR design. The first is e-graph rewriting with egg (<https://github.com/egraphs-good/egg>) as a generalisation of ABC's structural choices. The second is GPU execution of the data-parallel kernels.

Correctness comes before QoR. QoR may trail ABC in early phases and is closed incrementally. Where a pass falls short of ABC, the gap is measured and reported, not hidden, and a result that beats ABC along the way is welcome but not a requirement of any phase.

## Goals

abc-rust accepts the script, library files and XAIG input that Yosys's `abc9` writes, and returns a mapped AIGER file that Yosys reads back unchanged, so `abc9 -exe <abc-rust>` works with no Yosys changes.

On every reference flow, abc-rust's output is combinationally (or, with registers, sequentially) equivalent to its input. This is the only gate a phase must pass. LUT count, logic depth, edge count and runtime are compared against the reference ABC binary defined under benchmarking and reported, without a pass threshold or a runtime ceiling. QoR is counted on the `output.aig` that each tool writes, by one reader in the harness, not from Yosys's `stat` after reintegration; on picorv32 K=6 ABC's `&ps -l` reports 2297 LUTs and Yosys reports 2300 `$lut` cells after reintegration (`k6.log`). At the end of each phase the comparison runs against ABC executing the same truncated script, so a gap is attributed to the passes that exist.

Passes are exposed through a typed Rust API in which each pass takes a parameter struct with named fields. A human-readable script format maps one-to-one onto that API.

The AIG representation can be copied to a GPU and converted to and from an egg `EGraph` without pointer chasing.

## Non-goals

Formal verification is out of scope: the PDR, BMC, interpolation and liveness engines, and the `&verify` and `&cec` commands. Induction-based signal correspondence (`&scorr`) and SAT sweeping are in scope, because the synthesis flow depends on them.

Standard-cell mapping, Liberty and genlib libraries and ASIC timing are out of scope for the first version. Cell-delay-driven synthesis is expected later, for FPGA as well as ASIC, so the IR and timing model must not preclude it.

ABC's classic command set (`strash`, `map`, `amap`, the `Abc_Ntk_t` world) and readers for BLIF, Verilog or RTLIL are out of scope. Yosys does all HDL parsing and all architecture-specific preparation.

An RTLIL importer was considered and rejected. On picorv32 at K=6 the XAIG handoff (`write_xaiger`, `read_aiger`, `aigmap`, reintegration) takes 0.43 s of a 3.25 s run (`k6.log`, Yosys 0.68), and Yosys's semantic preparation (flattening, box extraction, flop handling) would have to be reimplemented. If the handoff dominates on larger designs, a Yosys plugin calling abc-rust over a C ABI on the in-memory design is the follow-up, not a new file format.

## Anti-goals

abc-rust fails loudly. ABC's `&mfs` in the generic flow prints "Timing manager is given but there is no GIA of boxes", fails, and Yosys silently keeps the pre-`&mfs` result. abc-rust never degrades to a fallback result; a pass that cannot run is an error with the reason stated. That failure is a defect of the reference binary: source `4161992` fails only when the design has boxes and no box AIG (`giaMfs.c:570`). abc-rust follows the source, so `&mfs` runs on the generic flow, and the generic-flow baseline for the full default script comes from an ABC built at `4161992` rather than from the reference binary.

A line-by-line transliteration of ABC's C that reproduces its opacity in Rust is a failure even if QoR matches. Porting follows the behaviour of ABC's source, not its data-structure layout. Where the source and the published paper disagree, the source wins, because ABC's defaults carry heuristics no paper describes. On the phase 1 fixtures, `&if`'s default `fPreprocess` rounds (`ifCore.c:121-138`) are worth 224 of the 259 LUTs by which the paper-based mapper trailed ABC. Every default code path of a command in the reference flows is ported. A non-default option is ported only when a flow in scope sets it, and it becomes a typed parameter. A deliberate departure from ABC's behaviour is a named non-default option measured against the faithful path.

Global mutable state equivalent to `Abc_Frame_t` is excluded. A flow owns its network and passes take it by value or by mutable reference.

## Integration contract

Yosys launches the ABC binary as `"<exe>" -s -f <tmpdir>/abc.script` (`passes/techmap/abc9_exe.cc:289` in Yosys `365bb88`). The script has the following shape, with `{W}`, `{D}` and `{R}` substituted by Yosys.

```
read_lut <tmpdir>/input.lut; read_box <tmpdir>/input.box;
&read <tmpdir>/input.xaig; &ps;
&scorr; &sweep; &dc2; &dch -f -r; &ps; &if {W} {D} {R} -v;
&write -n <tmpdir>/output.aig; &mfs;
&ps -l; &write -n <tmpdir>/output.aig; &verify [-s]
```

The default script string is `abc9.script.default` in `passes/techmap/abc9.cc:41`. `-W` is the wire delay, `-D` the delay target and `-R` is present only when the `abc9.if.R` scratchpad entry is set. `&verify -s` replaces `&verify` in `-dff` mode. `&ps` and `-v` are reporting only.

The input files are the `read_lut` LUT library text, the `read_box` box library text and XAIG, which is binary AIGER with the extension sections `c`, `r`, `s`, `a`, `h` and `i` (`backends/aiger/xaiger.cc`). The output is binary AIGER with an `m` mapping section, parsed by `frontends/aiger/aigerparse.cc:435`. Box and LUT library formats and the exact XAIG section semantics are defined by the Yosys writer and the ABC reader (`aig/gia/giaAiger.c`), which are the specification.

abc-rust parses ABC's script syntax only for the commands that appear in the supported Yosys `abc9` scripts. An unrecognised command or flag is an error. The supported scripts are `abc9.script.default`, `abc9.script.default.area` (which adds `&if -a`, area-oriented mapping) and `abc9.script.default.fast` (`&if` alone). The `abc9.script.flow`, `flow2`, `flow3` and `flow3mfs` scripts add `&st`, `&syn2`, `&synch2`, `&unmap`, `&save`, `&load` and other commands and are out of scope for the first version. This scope is the builder's call.

## Reference flows

Two flows define the baseline. The generic flow exercises the combinational core, and the Xilinx flow serves only as a test harness for boxes, registers and `&mfs`; the project stays architecture-agnostic.

| Flow | Yosys commands | LUTs | Levels | Notes |
|---|---|---|---|---|
| generic K=4 | `synth -flatten -noabc; abc9 -lut 4` | 3674 | 13 | 12,299 ANDs in, no boxes, `&mfs` fails in ABC |
| generic K=6 | `synth -flatten -noabc; abc9 -lut 6` | 2297 | 8 | as above |
| Xilinx `-dff` | `synth_xilinx -flatten -abc9 -dff` | 990 | 7 | 573 flop boxes, 109 boxes, `&scorr` reduces flops to 563, `&mfs` runs |

All rows are picorv32 (YosysHQ/picorv32 HEAD) on Yosys 0.68 with its bundled `yosys-abc`, and ABC's `&verify` reports equivalence on each. The Xilinx LUT count is not comparable to the generic rows because carry chains and wide multiplexers leave ABC as boxes.

Generic `synth` cannot exercise `-dff`. With `dfflegalize -cell $_DFF_P_ 01` followed by `abc9 -lut 6 -dff`, ABC still reports "The network is combinational". Registers reach ABC only as flop boxes under an architecture techlib, so register and box support is tested through the Xilinx flow.

## Pass inventory

Line counts are `wc -l` on ABC `4161992`.

| Command | ABC implementation | Source | SAT |
|---|---|---|---|
| `&scorr` | Under `abc9 -dff` the XAIG has no latches; flops arrive as `$abc9_flop` boxes, so `Gia_ManSweepWithBoxes` collapses them into a sequential GIA and runs `Cec_ManLSCorrespondenceClasses` (k-induction register correspondence), once per clock domain. Without flop boxes it prints "The network is combinational" and returns | `aig/gia/giaSweep.c`, `proof/cec/cecCorr.c` | yes |
| `&sweep` | `Gia_ManFraigSweepSimple`, or `Gia_ManSweepWithBoxes` with boxes; both run `Dch_ComputeEquivalences` (8 simulation words, 1000 conflicts) then `Gia_ManEquivReduce` | `aig/gia/giaSweep.c` (1,111), `proof/dch` | yes |
| `&dc2` | `Gia_ManCompress2` → `Dar_ManCompress2`: balance, rewrite, refactor, balance, rewrite, zero-cost rewrite, balance, zero-cost refactor, zero-cost rewrite, balance | `opt/dar` (17,362 including `darLib.c` tables) | no |
| `&dch -f -r` | `Dch_ComputeEquivalences`: three rewritten snapshots (light synthesis with `-f`), SAT sweeping into choice classes, redundant support skipped with `-r`; defaults 8 simulation words, 1000 conflicts per node | `proof/dch` (3,103) plus `opt/dar` | yes |
| `&if` | priority-cut LUT mapping on the choice network; defaults 8 cuts per node, 1 area-flow and 2 exact-area iterations, edge recovery on | `aig/gia/giaIf.c` (3,402), `map/if` core (21,669 total) | no |
| `&mfs` | `Gia_ManPerformMfs` → `Sfm`, don't-care-based resubstitution on the mapped network | `aig/gia/giaMfs.c` (643), `opt/sfm` (6,993) | yes |

Boxes and timing pass through ABC's timing manager (`misc/tim`, about 1,600 lines; `aig/gia/giaTim.c`, 1,258). The code on the critical path is estimated at 25k to 40k lines of C. The estimate is not exact because `map/if` and `opt/dau` (DSD, which `&if` may pull in) were not split by function.

`opt/dar` is ported once and serves `&dc2` and the snapshot generation inside `&dch`. `proof/dch` equivalence computation serves both `&dch` and `&sweep`. Four of the six commands need SAT: `&sweep`, `&dch` and `&mfs` through CNF, and `&scorr` through ABC's circuit-based solvers (`giaCSat.c`, `giaCTas.c`), which its defaults select with `fUseCSat=1`.

## Architecture as decided

The core IR is an AIG held in an index-based arena. A literal is a node index with a complement bit, fanins are stored in struct-of-arrays form and structural hashing deduplicates AND nodes. Choice classes live in a side table over node indices, not in the node records. This layout is the GIA layout in ABC and is chosen because a contiguous array copies to a GPU buffer in one transfer and maps to e-classes by index.

The mapped network, the box set, the flop set and the timing model are separate typed structures that reference AIG node indices. A LUT library is a typed value parsed from `read_lut` text, not a global.

The e-graph work enters between `&dc2` and `&if`. `&dch` builds equivalence classes over rewritten snapshots and `&if` maps over those classes; an egg `EGraph` over AIG operators generalises that choice network. Conversion from an egg extraction or e-class set back into the choice side table is the interface, so the mapper is shared by both paths.

GPU candidates are the data-parallel kernels: random simulation that forms candidate equivalence classes in `&sweep`, `&dch` and `&scorr`, cut enumeration and truth-table computation in `&if`. GPU work comes after CPU parity on the reference flows.

Each pass is a function over the network with a parameter struct. Field names are descriptive (`wire_delay`, `delay_target`, `light_synthesis`, `skip_redundant_support`) and ABC's single-letter flags are translated only in the compatibility parser. The readable script format names a pass and its fields, for example `choices light_synthesis=true skip_redundant_support=true`, and an unknown pass or field is an error.

The SAT solver is an existing Rust crate, not a port of ABC's `sat/bsat` (17,277 lines). ABC issues thousands of small incremental queries with conflict limits during sweeping. The phase 3 benchmark ran `&sweep` with default parameters on the 18 `*_k*` fixtures and `picorv32_xilinx` with batsat 0.6 (a pure-Rust MiniSat 2.2 port) and with CaDiCaL 3.0.1 through `cadical-sys` 0.8 (the `cadical` crate has no top-level propagation for `simplify`). batsat matched the yosys-abc AND count on all 19 fixtures (picorv32 11,946, picorv32_xilinx 4,207); CaDiCaL matched 17 and left 11,951 ANDs on both picorv32 fixtures. Neither solver hit the 1000-conflict limit and every picorv32 model satisfied all clauses, so the gap comes from the counterexamples that refine the candidate classes. The total run time was 157 ms for batsat and 151 ms for CaDiCaL. CaDiCaL was faster on picorv32_k4 (43.0 against 47.6 ms) and priority (6.4 against 7.9 ms), and batsat on picorv32_xilinx (39.6 against 43.9 ms) and on the small fixtures. abc-rust uses batsat, and the solver sits behind a trait so the choice stays local.

## Verification

Yosys appends `&verify` (or `&verify -s` with `-dff`) unless the `abc9.verify` scratchpad entry is false (`abc9_exe.cc:258-263`). abc-rust rejects `&verify` as an unsupported command, so flows using abc-rust set `scratchpad -set abc9.verify 0`. The rejection is loud by design: accepting the command without checking would report an equivalence that was never proven.

Every pass in the test suite is checked for equivalence between its input and output by `yosys-abc` `&cec` on the same pair of files, and end-to-end runs use Yosys `equiv_opt`. The checker exists only in tests; the shipped tool never calls ABC.

End-to-end tests run Yosys with `abc9 -exe <abc-rust>` and check that Yosys reintegrates the result and that ABC's `&cec` agrees with abc-rust's output.

Tests are parameterised over designs, K values and flows, so a new benchmark is a new row rather than a new test function.

## Benchmarking

The QoR harness runs ABC and abc-rust on the same `input.xaig`, `input.lut` and `input.box` and reports LUT count, logic depth, edge count and runtime per design. The design set is the three reference flows plus the EPFL combinational benchmark suite (<https://github.com/lsils/benchmarks>), converted to XAIG through Yosys. Results are compared per pass where both tools expose the intermediate network, so a regression is attributed to the pass that caused it. `qor-report full-flow` produces this per-pass comparison in `docs/qor/full_flow.md`.

The reference ABC binary is the `yosys-abc` bundled with Yosys 0.68 (git `38e001a`), which produced every number in this document. It reports only "ABC 1.01" and its source commit in the YosysHQ ABC fork was not identified, so the harness records the binary's SHA-256 with each result. Source citations refer to berkeley-abc `4161992` and Yosys `365bb88`, which are reading references and may differ in detail from the binary. A change of the reference binary regenerates the baseline table.

## Phasing

Each phase ends with abc-rust running inside Yosys on the reference flows and the QoR table regenerated. Phase 1's table is `docs/qor/phase1.md`, and `docs/qor/full_flow.md` covers every pass of the abc9 script.

1. XAIG and AIGER I/O, the LUT library reader, the AIG arena and `&if` alone. Yosys's `abc9.script.default.fast` script is `&if` only, so this phase has a direct ABC counterpart on identical input.
2. `opt/dar` (`&dc2`): balancing, rewriting with ABC's precomputed 4-input subgraph library and refactoring.
3. SAT solver selection, SAT sweeping and `&sweep`.
4. `&dch` structural choices and choice-aware mapping in `&if`.
5. `&mfs`, including the no-box case where ABC fails.
6. Boxes, the timing manager, flop boxes and `&scorr`, tested on the Xilinx flow.
7. E-graph choice generation with egg, compared against `&dch`.
8. GPU kernels.

## Left to the builder

The crate and module layout, the hash table and arena details, cut and truth-table data structures, the error type hierarchy and the concrete syntax of the readable script beyond the rules above are left to the builder. The choice of SAT crate follows the benchmark in phase 3. ABC's rewriting library (`darLib.c` tables) may be regenerated or imported as data, at the builder's discretion, provided the result is reproducible.

## Open questions

The GPU backend is undecided. The local machine has an AMD GPU (PCI device `744c`, Navi 31) and no CUDA, which rules out CUDA for local runs.
