<img src="assets/icon.svg" width="64" height="64" alt="">

# abc-rust

abc-rust is a Rust port of the [ABC](https://github.com/berkeley-abc/abc) passes that the Yosys `abc9` flow runs. The `abc-rust` binary reads the same script and files as `yosys-abc`, so Yosys can call it in place of ABC. The library also exposes the passes and an FPGA LUT synthesis engine built on them.

## Scope

The binary accepts `read_lut`, `read_box`, `&read`, `&ps`, `&scorr`, `&sweep`, `&dc2`, `&dch`, `&if`, `&mfs`, `&write`, `&verify`, `echo` and `time`. Any other command stops the script with an error before a pass runs.

`&verify` checks the design against the file `&read` loaded, so Yosys can keep `abc9.verify` at its default. Unlike ABC, abc-rust exits non-zero when the verdict is not "Networks are equivalent.". Combinational checking ends undecided only when a SAT call exceeds `-C` conflicts (default 1000). `-s` proves sequential equivalence by signal correspondence with 1, 2 and 4 frames and reports undecided when that induction is too weak. ABC's interpolation, reachability and PDR stages are not ported. `-y` writes the object ID mapping that Yosys main reads from the `y` section of `output.aig`.

Each pass follows the ABC source at commit `4161992`. `docs/architecture.md` lists the ABC functions behind each module. Against yosys-abc from Yosys 0.68, `&if` gives identical LUT, level and edge counts on all 18 fixtures in `docs/qor/phase1.md`. Over the full abc9 script, `docs/qor/full_flow.md` marks 10 of 171 per-pass rows as different. The cause is batsat replacing ABC's bsat in `&dch` and `&mfs`.

The `fpga` module and the additions listed under "FPGA synthesis" in `docs/architecture.md` are original work. The abc9 script does not call them.

## Use with Yosys

```sh
cargo build --release
yosys -p 'read_verilog design.v; synth -flatten -noabc;
          abc9 -lut 6 -exe target/release/abc-rust'
```

For a vendor flow, set the executable through the scratchpad:

```sh
yosys -p 'read_verilog design.v;
          scratchpad -set abc9.exe target/release/abc-rust;
          synth_xilinx -flatten -abc9 -dff'
```

## Tests

`cargo test` runs the unit tests, the fixture tests against recorded yosys-abc output and `tests/yosys_e2e.rs`. The end-to-end tests need `yosys` and `yosys-abc` from Yosys 0.68 (`38e001a`) on `PATH`, and they fail when either is missing. The tests without Yosys run with:

```sh
cargo test --release --lib --test io_aiger --test io_libraries --test map_luts --test script --test fpga_synth
```

`scripts/gen_fixtures.sh` regenerates `tests/fixtures` from `tests/designs` and refuses any Yosys other than `38e001a`. `qor-report` regenerates the tables in `docs/qor`.

## Licence

abc-rust is released under the MIT licence in `LICENSE`. It is derived from ABC, and `src/opt/dar/lib_data.rs` is generated from ABC's `darData.c`, so the ABC copyright notice in `LICENSE-ABC` applies to those parts and must stay with every copy. The test designs keep their own licences, listed in `tests/designs/README.md`.
