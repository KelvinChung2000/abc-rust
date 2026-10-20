# Phase 1 QoR: `&if` against yosys-abc

Each row maps the same fixture (`tests/fixtures/<design>_k<K>/`: `input.xaig`, `lutdefs.txt`, `input.box`) with `read_lut; read_box; &read; &ps; &if -v; &ps -l; &write -n` in both tools. LUTs, levels and edges are counted by abc-rust's `read_xaig` and `LutMapping::stats` on the `output.aig` each tool writes; both mappings pass `LutMapping::validate`. ABC times are wall-clock times of a `yosys-abc -s -f` process; abc-rust runs in-process through `abc_rust::script::run_script`, the same entry point as the `abc-rust` binary, so its times exclude process start-up. LUT ratio is abc-rust LUTs over ABC LUTs. QoR is reported, not gated.

Regenerate with `cargo run --release --bin qor-report -- --fixtures tests/fixtures --abc "$(command -v yosys-abc)"`.

| Design | K | ABC LUTs | ABC levels | ABC edges | ABC s | abc-rust LUTs | abc-rust levels | abc-rust edges | abc-rust s | LUT ratio |
|---|---|---|---|---|---|---|---|---|---|---|
| cavlc | 4 | 288 | 6 | 1039 | 0.010 | 288 | 6 | 1039 | 0.002 | 1.000 |
| cavlc | 6 | 122 | 4 | 628 | 0.013 | 122 | 4 | 628 | 0.003 | 1.000 |
| ctrl | 4 | 53 | 3 | 182 | 0.009 | 53 | 3 | 182 | 0.001 | 1.000 |
| ctrl | 6 | 28 | 2 | 136 | 0.009 | 28 | 2 | 136 | 0.001 | 1.000 |
| dec | 4 | 288 | 2 | 640 | 0.009 | 288 | 2 | 640 | 0.001 | 1.000 |
| dec | 6 | 287 | 2 | 684 | 0.009 | 287 | 2 | 684 | 0.001 | 1.000 |
| edge_cases | 4 | 2 | 1 | 5 | 0.008 | 2 | 1 | 5 | 0.000 | 1.000 |
| edge_cases | 6 | 2 | 1 | 5 | 0.008 | 2 | 1 | 5 | 0.000 | 1.000 |
| i2c | 4 | 527 | 7 | 1848 | 0.012 | 527 | 7 | 1848 | 0.004 | 1.000 |
| i2c | 6 | 350 | 4 | 1654 | 0.014 | 350 | 4 | 1654 | 0.006 | 1.000 |
| int2float | 4 | 93 | 6 | 339 | 0.009 | 93 | 6 | 339 | 0.001 | 1.000 |
| int2float | 6 | 49 | 3 | 256 | 0.010 | 49 | 3 | 256 | 0.001 | 1.000 |
| picorv32 | 4 | 3856 | 12 | 13305 | 0.045 | 3856 | 12 | 13305 | 0.039 | 1.000 |
| picorv32 | 6 | 2131 | 8 | 10632 | 0.076 | 2131 | 8 | 10632 | 0.063 | 1.000 |
| priority | 4 | 327 | 62 | 1161 | 0.011 | 327 | 62 | 1161 | 0.003 | 1.000 |
| priority | 6 | 219 | 31 | 1074 | 0.012 | 219 | 31 | 1074 | 0.006 | 1.000 |
| router | 4 | 103 | 18 | 341 | 0.009 | 103 | 18 | 341 | 0.001 | 1.000 |
| router | 6 | 64 | 11 | 306 | 0.010 | 64 | 11 | 306 | 0.002 | 1.000 |
