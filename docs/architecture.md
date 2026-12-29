# abc-rust architecture

abc-rust ports the part of berkeley-abc that Yosys `abc9` drives. The reference is the ABC source
(commit 4161992), including its undocumented defaults. Each ported function carries a
`/// Port of X (file.c).` line naming the ABC function and file.
The FPGA synthesis modules in the section of that name are not ports and carry no such line.

## Core data

| Module | Contents | ABC sources |
|---|---|---|
| `aig` | `Aig`, the struct-of-arrays GIA (`Gia_Man_t`): var 0 is the constant, CIs and ANDs share the var space, COs are a separate literal list. `strash` (`Gia_ManHashAnd`, read-time strash plus cleanup), `dup` (generic duplicators, `Gia_ManCleanup`, `Gia_ManDupNormalize`, `Gia_ManDupMoveLast`), `equiv` (`Gia_Rpr_t` candidate classes, the proved `Representatives` that `&sweep`'s engine returns, `Gia_ManEquivReduce`), `choice` (`ChoiceAig`, the choice side table (`pSibls`) that choice generators build and `&if` maps), `seq` (`SeqAig`, PIs/ROs and POs/RIs), `random` (`Gia_ManRandom`) | giaHash.c, giaDup.c, giaScl.c, giaUtil.c, giaTim.c, giaEquiv.c, cecClass.c |
| `tim` | `TimingManager` (`Tim_Man_t`): CIs are the PIs then the box outputs, COs are the box inputs then the POs. Load and save of the `h` section, delay tables, arrival and required propagation through boxes, `Tim_ManReduce` | timMan.c, timDump.c, timBox.c, timTime.c, ifLibBox.c |
| `design` | `Design`: the AIG plus what ABC keeps beside a `Gia_Man_t` for an XAIG (`pManTime`, `pAigExtra`, `vRegClasses`, `vRegInits`). `dup` holds the box-aware duplicators, `sweep` the shared `Gia_ManSweepWithBoxes` pipeline | giaTim.c, giaSweep.c |
| `truth` | Truth tables, ISOP and factoring, truth-to-AIG | kitTruth.c, kitIsop.c, kitSop.c, kitFactor.c, kitGraph.c, kitHop.c, giaTruth.c |
| `sat` | The `SatSolver` trait with bsat's conflict-limit and final-conflict semantics, and `BatSat`, its adapter on the batsat crate (MiniSat 2.2), chosen by the phase 3 `&sweep` benchmark for AND-count parity with ABC (see the spec's SAT paragraph). Passes are generic over the trait | satSolver.c (semantics only) |

## I/O and script

| Module | Contents | ABC sources |
|---|---|---|
| `io::aiger` | `read_xaig` reads the AIG and the sections `a`, `h`, `i`, `o`, `r`, `s`, `m`, `n`, `y` into an `Xaig { design, mapping, model_name, obj_id_map, file_lits }`, including the init-1 transformation. `write_mapped_aiger` writes the AIG, `a`, `i`, `o`, `h`, `m`, `r`, `s`, `y` in Gia_AigerWriteS order | giaAiger.c; Yosys backends/aiger/xaiger.cc, frontends/aiger/aigerparse.cc |
| `io::lut_library`, `io::box_library` | `read_lut` and `read_box` libraries | ifLibLut.c, ifLibBox.c |
| `script` | The ABC command-line subset (`read_lut`, `read_box`, `&read`, `&ps`, `&scorr`, `&sweep`, `&dc2`, `&dch`, `&if`, `&mfs`, `&write`, `&verify`, `echo`, `time`) and the `Session` that runs it | abc.c (command option parsing) |
| `bin/qor_report` | Runs yosys-abc and abc-rust on the fixtures and tabulates LUTs, levels and edges after `&if` (`phase1`), or with `full-flow` the counts after every pass of the abc9 script (`full_flow`); `fixture` discovers fixtures and runs the tools | none |

## Passes

| Module | Entry points | ABC command | ABC sources |
|---|---|---|---|
| `opt::dar` | `dc2`, `dch_snapshots`, `choice_miter` | `&dc2`, the synthesis part of `&dch` | darCore.c, darScript.c, darBalance.c, darRefact.c, darCut.c, darLib.c, darPrec.c, aig*.c, giaAig.c |
| `opt::dar::aig_man` | `AigMan`, ABC's mutable `Aig_Man_t` with fanouts, levels and MFFCs, for `&dc2` and the `&dch` snapshots | aigMan.c, aigObj.c, aigTable.c, aigFanout.c, aigMffc.c, aigTiming.c, aigUtil.c |
| `proof::dch` | `compute_equivalences`, `compute_choices` | `&dch` | dchCore.c, dchMan.c, dchClass.c, dchSim.c, dchSimSat.c, dchSat.c, dchSweep.c, dchCnf.c, dchChoice.c |
| `proof::csat` | `cbs`, `tas` circuit SAT | used by `&scorr` | giaCSat.c, giaCTas.c |
| `opt::sweep` | `sweep` | `&sweep` | giaSweep.c |
| `proof::scorr` | `scorr` | `&scorr` | cecCorr.c, cecClass.c, cecSeq.c, cecSolve.c, cecMan.c |
| `proof::verify` | `verify_with_boxes` | `&verify` | giaTim.c (Gia_ManVerifyWithBoxes, Gia_ManVerifyFindNameMapping), timMan.c (Tim_ManAlignTwo), cecCec.c, fraSec.c (induction stage only) |
| `opt::sfm` | `mfs` | `&mfs` | sfmCore.c, sfmNtk.c, sfmWin.c, sfmSat.c, sfmCnf.c, giaMfs.c |
| `map` | `map_luts`, `map_network` | `&if` | ifCore.c, ifMap.c, ifCut.c, ifReduce.c, ifTime.c, ifTruth.c, ifMan.c, ifUtil.c, giaIf.c |

## FPGA synthesis

These modules are original work built on the ported passes. They carry no `Port of` line, and no
ABC command reproduces their output. The abc9 script never calls them, and their additions to
`map` and `opt::sfm` are off by default, so the parity tests above do not cover them. The window
simulation in `opt::sfm` is the exception: `&mfs` always uses it and the parity tests cover it.

| Module | Entry points | Mechanism |
|---|---|---|
| `fpga` | `synthesize`, `synthesize_rounds`, `synthesize_each_round` | Multi-snapshot AIG optimisation, `dch` choices, `map_network`, `mfs` and `lutpack` for a `LutArch` (uniform, fracturable or dual-output), keeping every feedback round |
| `fpga::best` | `synthesize_best` | Runs the abc9 recipe (`&dc2; &dch -f -r; &if; &mfs`) and every round of the Delay, Balanced 0% (at its own and at zero `&mfs` growth) and Area goals in parallel on one swept AIG. Keeps the candidate of least area whose delay under `SynthTiming` meets a `DelayBound`: the abc9 recipe's delay or the least delay over all candidates |
| `fpga::placement` | `WireDelay`, `PlacedWires` | Delay per connection from a placement. CIs, COs and nodes with the function of a placed LUT are fixed, and a quadratic placement puts every other node between them, once per mapping and once more on the final LUTs for the score. `&mfs` and `lutpack` do not read these delays |
| `map::wires` | `NodeWires`, `DistanceTable` | The position of every var and CO that `map_network` maps, and wire delay by horizontal and vertical distance |
| `map::mapping` | `LutMapping::delay` | Latest CO arrival of a mapping under a LUT library's pin delays, the wire delays and CI arrivals, equal to the mapper's final delay for the same positions |
| `map::mapping` | `LutMapping::area`, `LutMapping::pairs` | Area of a mapping under a LUT library. With a dual-output pair rule, a greedy matching gives each LUT at most one partner, and `synthesize` and `synthesize_best` rank results by that area |
| `opt::dar::resub` | `resub_aig` | Bit-parallel 0- to 3-resubstitution over reconvergence-driven cuts, after `Abc_NtkResubstitute` (abcResub.c) |
| `opt::dar` | `balance_aig`, `rewrite_aig`, `refactor_aig` | AIG-level wrappers of the `&dc2` building blocks |
| `opt::lutpack` | `lutpack` | Support minimisation, single-fanout collapse and cone resynthesis over a LUT mapping |
| `opt::decomp` | `decompose` | Recursive Ashenhurst-Curtis decomposition into K-LUTs whose bound sets may share free-set inputs, after the idea of ABC `lutpack` (opt/lpk) |
| `opt::sfm` | `MfsParams::max_lut_size` | 2-divisor resubstitution that removes a single-fanout fanin when `max_lut_size` is set |
| `opt::sfm` | `mfs` | Window simulation that skips SAT calls on fanins it proves essential. It is always on, and the result is identical to running every call |
| `map` | `MapLutParams::area_only`, `LutLibrary::pairing`, `cut_pool` | Area-only mapping rounds, a dual-output pairing cost in cut selection, and per-node priority cuts with truth tables for callers that select cuts themselves |

## The design value

`Design::new` checks that the CI and CO counts match the timing manager, that the box AIG has one
CO per box output, that each register class has a Tim PI and PO, and that the inits match the
classes. It does not require normalisation and does not check box AIG widths; the duplicators
that need these check them and return a `DesignError`, where ABC asserts.

Flops are not GIA registers (`Gia_ManRegNum` is 0, as in every XAIG). A flop is a pair of a Tim
PI (its output) and a Tim PO (its input) among the last `reg_box_num` of each, with a clock
domain from `r` and an init from `s`.

`Design::with_aig` is `Gia_ManTransferTiming`: the same timing manager, box AIG and register data
around a new AIG with the same CIs and COs.

## Boxed sweeping

`design::sweep::sweep_with_boxes` is `Gia_ManSweepWithBoxes`. `&sweep` calls it with a
combinational engine (`pParsC`), and `&scorr` calls it with a sequential engine (`pParsS`).

1. `dup_unnormalize` places each box's output CIs after the logic of its inputs.
2. `dup_collapse` inlines white boxes from the box AIG. It keeps black-box outputs as CIs and
   flops as registers when `seq` is set (`fSeq = pParsC == NULL`).
3. The engine computes equivalence classes. `&scorr` with several clock domains runs once per
   domain (`Gia_ManSweepWithBoxesAndDomains`).
4. `select_reprs` (`Gia_ManFraigSelectReprs`) and `fraig_reduce` (`Gia_ManFraigReduceGia`) merge
   the classes.
5. `dup_with_boxes` (`Gia_ManDupWithBoxes`) rebuilds the boxed AIG. It drops unused boxes and
   flops, reduces the timing manager and updates the box AIG (`Gia_ManUpdateExtraAig2`).
6. `dup_normalize` puts the CIs first again.

`&mfs` uses the same design value: `opt::sfm::extract` reads box functions from the box AIG, and
`opt::sfm::insert` rebuilds the design with `Tim_ManReduce` and `Gia_ManUpdateExtraAig2`.

## Data flow

```text
input.xaig ──read_xaig──▶ Xaig { Design(raw AIG, tim, box AIG, classes, inits), m, n }
                              │ strash_and_cleanup + Design::with_aig        (&read)
                              ▼
                           Design ──scorr──▶ Design ──sweep──▶ Design        (&scorr, &sweep)
                              │
                              ├──dc2 / dch_snapshots + compute_choices──▶ ChoiceAig  (&dc2, &dch)
                              ▼
                    map_network(Network, TimingManager) ──▶ LutMapping       (&if)
                              │
                              ├──mfs(Design, LutMapping)──▶ Design + LutMapping (&mfs)
                              ▼
                    write_mapped_aiger(Design, LutMapping) ──▶ output.aig    (&write)
```

The session runs `read_lut`, `read_box`, `&read`, `&ps`, `&scorr`, `&sweep` (with `BatSat`), `&dc2`,
`&dch` (with `BatSat`), `&if` (`map_network` on the AIG or on the choices of `&dch`, through the
boxes of the timing manager when it has any), `&mfs` (with `BatSat`) and `&write`. Every command that replaces the AIG drops
the LUT mapping and the choices, as Abc_FrameUpdateGia does; `&if` on choices installs the AIG
rebuilt from the chosen structures. A failed sweep is an error where ABC prints a message and keeps
the AIG. `&dc2` with a timing manager starts the CIs at the levels of `Design::level_with_boxes`
(Gia_ManLevelWithBoxes), which is an error where ABC falls back to levels without boxes. When
Gia_ManTestChoices fails, `&dch` is an error, where ABC keeps the input AIG without a timing manager
and keeps choices that `&if` cannot map with one. `&scorr`
on a design without flop boxes prints "The network is combinational." and keeps the AIG, mapping and
choices, as ABC returns before Abc_FrameUpdateGia; with flop boxes and no box AIG it is an error
where ABC prints and keeps the design. `&mfs` needs a LUT mapping and installs its result with the
new mapping. When Gia_ManPerformMfs refuses the input (a LUT or white box with more than 15 inputs,
or boxes without a box AIG), `&mfs` prints ABC's message and keeps the design, mapping and choices,
as Abc_FrameUpdateGia does with a NULL result. `read_xaig` returns the AIG as stored; `&read` strashes it, as Gia_AigerReadFromMemory
does while reading. The box AIG of `a` is strashed inside the reader, since ABC reads it recursively
with strashing.

## Tests

- `tests/io_aiger.rs`: header, mapping and section parsing, rejection of malformed files, writer
  round trips, and the boxed fixture `tests/fixtures/picorv32_xilinx` (generated by
  `synth_xilinx -flatten -abc9 -dff`) checked against yosys-abc `&ps`.
- `tests/map_luts.rs`, `tests/script.rs`, `tests/io_libraries.rs`: mapper, session and library
  parsing. `tests/script.rs` also checks against yosys-abc the AND count after `&sweep` and after
  `&dc2`, and the LUT count and levels after `&dch -f -r; &if`, the AND count after `&scorr`, and
  LUTs, edges and levels after the full script with `&mfs` against ABC built at 4161992, including
  the boxed `picorv32_xilinx` script and its `&ps` box counts.
- `tests/yosys_e2e.rs`: Yosys `abc9 -exe abc-rust` flows checked with `equiv_opt` (the picorv32
  run is `--ignored`), the default `abc9.verify` flows (`abc9 -lut`, `synth_xilinx -abc9` and
  `-abc9 -dff`) checked by abc-rust's `&verify` and by yosys-abc's, and tampered outputs and specs
  that `&verify` must reject.
- `tests/fpga_synth.rs`: `resub_aig`, `lutpack` and `synthesize` on the fixtures, each result
  proved equivalent to its input by SAT, and the fracturable and feedback-round variants.
- `qor-report` compares LUTs, levels and edges against yosys-abc on the `*_k*` fixtures that
  `scripts/gen_fixtures.sh` generates; `qor-report full-flow` compares every pass of the abc9
  script on these and `picorv32_xilinx`; its output is `docs/qor/full_flow.md`.
