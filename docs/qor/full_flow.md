# Full-flow QoR: the Yosys abc9 script per pass

Each fixture (`tests/fixtures/<design>_k<K>/` with `lutdefs.txt`, and the boxed `tests/fixtures/picorv32_xilinx/` with `input.lut`) runs `read_lut; read_box; &read; &scorr; &sweep; &dc2; &dch -f -r; &if <flags>; &mfs; &write -n` in yosys-abc and abc-rust, and in mfs-abc on the `<design>_k<K>` fixtures, with `&ps` after each pass and `&ps -l` after `&if` and `&mfs`. The `&if` flags are those of the fixture's `abc.script` (`-v`, and `-W 300 -v` for `synth_xilinx`). ANDs, choices (`ch`, printed only while the AIG has choices), LUTs, edges and levels are parsed from the `&ps` lines of both tools, ANSI codes stripped; the `&read` row is the input as read. The final mapping each tool writes passes `LutMapping::validate`.

The reference is yosys-abc (Yosys 0.68) for every pass, except `&mfs` on the `<design>_k<K>` fixtures: yosys-abc 0.68 skips `&mfs` there ("Abc_FrameUpdateGia(): Transformation has failed") because the design has a timing manager without boxes, so that row's reference is mfs-abc, berkeley-abc built at `4161992`, running the same script. On `picorv32_xilinx` yosys-abc runs `&mfs` and is the reference. A row is marked `differs` when any of its five counts differs. Known differences come from batsat replacing ABC's bsat: `&dch` on the i2c and picorv32 `_k` fixtures gives 2 more ANDs and 1 more choice, which carries into the later passes, such as the i2c_k4 edge counts after `&if` and `&mfs`. The `&mfs` AND count of cavlc_k6 (977 against 979) has the same cause although its `&mfs` input matches the reference. Every Sfm decision agrees. batsat returns shorter final conflicts than bsat at `sfmSat.c:193`, which gives two interpolants with extra don't-care minterms, and each of them is one AND smaller. Times are the wall-clock time of the whole script: a `-s -f` process for ABC, and `abc_rust::script::run_script` in-process for abc-rust, so abc-rust times exclude process start-up. QoR is reported, not gated.

Regenerate with `cargo run --release --bin qor-report -- --fixtures tests/fixtures --abc "$(command -v yosys-abc)" full-flow --mfs-abc "$ABC_4161992"`, where `$ABC_4161992` is the berkeley-abc `4161992` binary.

Reference binaries:

- yosys-abc `/home/kelvin/.local/state/yosys-0.68/bin/yosys-abc`, SHA-256 `42ff8dd3d3ee3ccb5407d6d6b1b9d388b1c3e184832cac69b1cb1bff11f11ad1`
- mfs-abc `/tmp/claude-1000/abcbuild/abc`, SHA-256 `bbf615143cebc683d9ff95378511eb141149ec858314c9e5118c97f0eff3c2b3`

| Fixture | Pass | Reference | ref and | ref ch | ref LUTs | ref edges | ref lev | abc-rust and | abc-rust ch | abc-rust LUTs | abc-rust edges | abc-rust lev | Differs |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| cavlc_k4 | `&read` | yosys-abc | 693 | - | - | - | - | 693 | - | - | - | - |  |
| cavlc_k4 | `&scorr` | yosys-abc | 693 | - | - | - | - | 693 | - | - | - | - |  |
| cavlc_k4 | `&sweep` | yosys-abc | 690 | - | - | - | - | 690 | - | - | - | - |  |
| cavlc_k4 | `&dc2` | yosys-abc | 647 | - | - | - | - | 647 | - | - | - | - |  |
| cavlc_k4 | `&dch -f -r` | yosys-abc | 1004 | 171 | - | - | - | 1004 | 171 | - | - | - |  |
| cavlc_k4 | `&if -v` | yosys-abc | 834 | - | 289 | 984 | 6 | 834 | - | 289 | 984 | 6 |  |
| cavlc_k4 | `&mfs` | mfs-abc | 806 | - | 285 | 970 | 6 | 806 | - | 285 | 970 | 6 |  |
| cavlc_k6 | `&read` | yosys-abc | 693 | - | - | - | - | 693 | - | - | - | - |  |
| cavlc_k6 | `&scorr` | yosys-abc | 693 | - | - | - | - | 693 | - | - | - | - |  |
| cavlc_k6 | `&sweep` | yosys-abc | 690 | - | - | - | - | 690 | - | - | - | - |  |
| cavlc_k6 | `&dc2` | yosys-abc | 647 | - | - | - | - | 647 | - | - | - | - |  |
| cavlc_k6 | `&dch -f -r` | yosys-abc | 1004 | 171 | - | - | - | 1004 | 171 | - | - | - |  |
| cavlc_k6 | `&if -v` | yosys-abc | 992 | - | 133 | 683 | 4 | 992 | - | 133 | 683 | 4 |  |
| cavlc_k6 | `&mfs` | mfs-abc | 979 | - | 131 | 671 | 4 | 977 | - | 131 | 671 | 4 | differs |
| ctrl_k4 | `&read` | yosys-abc | 174 | - | - | - | - | 174 | - | - | - | - |  |
| ctrl_k4 | `&scorr` | yosys-abc | 174 | - | - | - | - | 174 | - | - | - | - |  |
| ctrl_k4 | `&sweep` | yosys-abc | 169 | - | - | - | - | 169 | - | - | - | - |  |
| ctrl_k4 | `&dc2` | yosys-abc | 104 | - | - | - | - | 104 | - | - | - | - |  |
| ctrl_k4 | `&dch -f -r` | yosys-abc | 150 | 24 | - | - | - | 150 | 24 | - | - | - |  |
| ctrl_k4 | `&if -v` | yosys-abc | 145 | - | 55 | 174 | 3 | 145 | - | 55 | 174 | 3 |  |
| ctrl_k4 | `&mfs` | mfs-abc | 128 | - | 52 | 163 | 3 | 128 | - | 52 | 163 | 3 |  |
| ctrl_k6 | `&read` | yosys-abc | 174 | - | - | - | - | 174 | - | - | - | - |  |
| ctrl_k6 | `&scorr` | yosys-abc | 174 | - | - | - | - | 174 | - | - | - | - |  |
| ctrl_k6 | `&sweep` | yosys-abc | 169 | - | - | - | - | 169 | - | - | - | - |  |
| ctrl_k6 | `&dc2` | yosys-abc | 104 | - | - | - | - | 104 | - | - | - | - |  |
| ctrl_k6 | `&dch -f -r` | yosys-abc | 150 | 24 | - | - | - | 150 | 24 | - | - | - |  |
| ctrl_k6 | `&if -v` | yosys-abc | 203 | - | 29 | 135 | 2 | 203 | - | 29 | 135 | 2 |  |
| ctrl_k6 | `&mfs` | mfs-abc | 203 | - | 29 | 135 | 2 | 203 | - | 29 | 135 | 2 |  |
| dec_k4 | `&read` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k4 | `&scorr` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k4 | `&sweep` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k4 | `&dc2` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k4 | `&dch -f -r` | yosys-abc | 304 | 0 | - | - | - | 304 | 0 | - | - | - |  |
| dec_k4 | `&if -v` | yosys-abc | 352 | - | 288 | 640 | 2 | 352 | - | 288 | 640 | 2 |  |
| dec_k4 | `&mfs` | mfs-abc | 352 | - | 288 | 640 | 2 | 352 | - | 288 | 640 | 2 |  |
| dec_k6 | `&read` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k6 | `&scorr` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k6 | `&sweep` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k6 | `&dc2` | yosys-abc | 304 | - | - | - | - | 304 | - | - | - | - |  |
| dec_k6 | `&dch -f -r` | yosys-abc | 304 | 0 | - | - | - | 304 | 0 | - | - | - |  |
| dec_k6 | `&if -v` | yosys-abc | 397 | - | 287 | 684 | 2 | 397 | - | 287 | 684 | 2 |  |
| dec_k6 | `&mfs` | mfs-abc | 397 | - | 287 | 684 | 2 | 397 | - | 287 | 684 | 2 |  |
| edge_cases_k4 | `&read` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k4 | `&scorr` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k4 | `&sweep` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k4 | `&dc2` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k4 | `&dch -f -r` | yosys-abc | 6 | 0 | - | - | - | 6 | 0 | - | - | - |  |
| edge_cases_k4 | `&if -v` | yosys-abc | 7 | - | 2 | 5 | 1 | 7 | - | 2 | 5 | 1 |  |
| edge_cases_k4 | `&mfs` | mfs-abc | 7 | - | 2 | 5 | 1 | 7 | - | 2 | 5 | 1 |  |
| edge_cases_k6 | `&read` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k6 | `&scorr` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k6 | `&sweep` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k6 | `&dc2` | yosys-abc | 6 | - | - | - | - | 6 | - | - | - | - |  |
| edge_cases_k6 | `&dch -f -r` | yosys-abc | 6 | 0 | - | - | - | 6 | 0 | - | - | - |  |
| edge_cases_k6 | `&if -v` | yosys-abc | 7 | - | 2 | 5 | 1 | 7 | - | 2 | 5 | 1 |  |
| edge_cases_k6 | `&mfs` | mfs-abc | 7 | - | 2 | 5 | 1 | 7 | - | 2 | 5 | 1 |  |
| i2c_k4 | `&read` | yosys-abc | 1342 | - | - | - | - | 1342 | - | - | - | - |  |
| i2c_k4 | `&scorr` | yosys-abc | 1342 | - | - | - | - | 1342 | - | - | - | - |  |
| i2c_k4 | `&sweep` | yosys-abc | 1321 | - | - | - | - | 1321 | - | - | - | - |  |
| i2c_k4 | `&dc2` | yosys-abc | 1113 | - | - | - | - | 1113 | - | - | - | - |  |
| i2c_k4 | `&dch -f -r` | yosys-abc | 1940 | 270 | - | - | - | 1942 | 271 | - | - | - | differs |
| i2c_k4 | `&if -v` | yosys-abc | 1260 | - | 447 | 1536 | 5 | 1261 | - | 447 | 1537 | 5 | differs |
| i2c_k4 | `&mfs` | mfs-abc | 1211 | - | 429 | 1479 | 5 | 1212 | - | 429 | 1480 | 5 | differs |
| i2c_k6 | `&read` | yosys-abc | 1342 | - | - | - | - | 1342 | - | - | - | - |  |
| i2c_k6 | `&scorr` | yosys-abc | 1342 | - | - | - | - | 1342 | - | - | - | - |  |
| i2c_k6 | `&sweep` | yosys-abc | 1321 | - | - | - | - | 1321 | - | - | - | - |  |
| i2c_k6 | `&dc2` | yosys-abc | 1113 | - | - | - | - | 1113 | - | - | - | - |  |
| i2c_k6 | `&dch -f -r` | yosys-abc | 1940 | 270 | - | - | - | 1942 | 271 | - | - | - | differs |
| i2c_k6 | `&if -v` | yosys-abc | 1444 | - | 331 | 1509 | 3 | 1444 | - | 331 | 1509 | 3 |  |
| i2c_k6 | `&mfs` | mfs-abc | 1373 | - | 316 | 1441 | 3 | 1373 | - | 316 | 1441 | 3 |  |
| int2float_k4 | `&read` | yosys-abc | 260 | - | - | - | - | 260 | - | - | - | - |  |
| int2float_k4 | `&scorr` | yosys-abc | 260 | - | - | - | - | 260 | - | - | - | - |  |
| int2float_k4 | `&sweep` | yosys-abc | 258 | - | - | - | - | 258 | - | - | - | - |  |
| int2float_k4 | `&dc2` | yosys-abc | 204 | - | - | - | - | 204 | - | - | - | - |  |
| int2float_k4 | `&dch -f -r` | yosys-abc | 290 | 41 | - | - | - | 290 | 41 | - | - | - |  |
| int2float_k4 | `&if -v` | yosys-abc | 253 | - | 90 | 306 | 5 | 253 | - | 90 | 306 | 5 |  |
| int2float_k4 | `&mfs` | mfs-abc | 236 | - | 88 | 294 | 5 | 236 | - | 88 | 294 | 5 |  |
| int2float_k6 | `&read` | yosys-abc | 260 | - | - | - | - | 260 | - | - | - | - |  |
| int2float_k6 | `&scorr` | yosys-abc | 260 | - | - | - | - | 260 | - | - | - | - |  |
| int2float_k6 | `&sweep` | yosys-abc | 258 | - | - | - | - | 258 | - | - | - | - |  |
| int2float_k6 | `&dc2` | yosys-abc | 204 | - | - | - | - | 204 | - | - | - | - |  |
| int2float_k6 | `&dch -f -r` | yosys-abc | 290 | 41 | - | - | - | 290 | 41 | - | - | - |  |
| int2float_k6 | `&if -v` | yosys-abc | 285 | - | 46 | 230 | 3 | 285 | - | 46 | 230 | 3 |  |
| int2float_k6 | `&mfs` | mfs-abc | 270 | - | 44 | 219 | 3 | 270 | - | 44 | 219 | 3 |  |
| picorv32_k4 | `&read` | yosys-abc | 12299 | - | - | - | - | 12299 | - | - | - | - |  |
| picorv32_k4 | `&scorr` | yosys-abc | 12299 | - | - | - | - | 12299 | - | - | - | - |  |
| picorv32_k4 | `&sweep` | yosys-abc | 11946 | - | - | - | - | 11946 | - | - | - | - |  |
| picorv32_k4 | `&dc2` | yosys-abc | 10818 | - | - | - | - | 10818 | - | - | - | - |  |
| picorv32_k4 | `&dch -f -r` | yosys-abc | 20194 | 2446 | - | - | - | 20196 | 2447 | - | - | - | differs |
| picorv32_k4 | `&if -v` | yosys-abc | 12234 | - | 3674 | 12658 | 13 | 12233 | - | 3674 | 12658 | 13 | differs |
| picorv32_k4 | `&mfs` | mfs-abc | 12464 | - | 3666 | 12615 | 13 | 12466 | - | 3666 | 12615 | 13 | differs |
| picorv32_k6 | `&read` | yosys-abc | 12299 | - | - | - | - | 12299 | - | - | - | - |  |
| picorv32_k6 | `&scorr` | yosys-abc | 12299 | - | - | - | - | 12299 | - | - | - | - |  |
| picorv32_k6 | `&sweep` | yosys-abc | 11946 | - | - | - | - | 11946 | - | - | - | - |  |
| picorv32_k6 | `&dc2` | yosys-abc | 10818 | - | - | - | - | 10818 | - | - | - | - |  |
| picorv32_k6 | `&dch -f -r` | yosys-abc | 20194 | 2446 | - | - | - | 20196 | 2447 | - | - | - | differs |
| picorv32_k6 | `&if -v` | yosys-abc | 13250 | - | 2297 | 10882 | 8 | 13250 | - | 2297 | 10882 | 8 |  |
| picorv32_k6 | `&mfs` | mfs-abc | 13686 | - | 2292 | 10836 | 8 | 13687 | - | 2292 | 10836 | 8 | differs |
| priority_k4 | `&read` | yosys-abc | 978 | - | - | - | - | 978 | - | - | - | - |  |
| priority_k4 | `&scorr` | yosys-abc | 978 | - | - | - | - | 978 | - | - | - | - |  |
| priority_k4 | `&sweep` | yosys-abc | 978 | - | - | - | - | 978 | - | - | - | - |  |
| priority_k4 | `&dc2` | yosys-abc | 703 | - | - | - | - | 703 | - | - | - | - |  |
| priority_k4 | `&dch -f -r` | yosys-abc | 1193 | 154 | - | - | - | 1193 | 154 | - | - | - |  |
| priority_k4 | `&if -v` | yosys-abc | 851 | - | 259 | 883 | 50 | 851 | - | 259 | 883 | 50 |  |
| priority_k4 | `&mfs` | mfs-abc | 816 | - | 257 | 874 | 50 | 816 | - | 257 | 874 | 50 |  |
| priority_k6 | `&read` | yosys-abc | 978 | - | - | - | - | 978 | - | - | - | - |  |
| priority_k6 | `&scorr` | yosys-abc | 978 | - | - | - | - | 978 | - | - | - | - |  |
| priority_k6 | `&sweep` | yosys-abc | 978 | - | - | - | - | 978 | - | - | - | - |  |
| priority_k6 | `&dc2` | yosys-abc | 703 | - | - | - | - | 703 | - | - | - | - |  |
| priority_k6 | `&dch -f -r` | yosys-abc | 1193 | 154 | - | - | - | 1193 | 154 | - | - | - |  |
| priority_k6 | `&if -v` | yosys-abc | 983 | - | 180 | 812 | 26 | 983 | - | 180 | 812 | 26 |  |
| priority_k6 | `&mfs` | mfs-abc | 854 | - | 180 | 810 | 26 | 854 | - | 180 | 810 | 26 |  |
| router_k4 | `&read` | yosys-abc | 257 | - | - | - | - | 257 | - | - | - | - |  |
| router_k4 | `&scorr` | yosys-abc | 257 | - | - | - | - | 257 | - | - | - | - |  |
| router_k4 | `&sweep` | yosys-abc | 257 | - | - | - | - | 257 | - | - | - | - |  |
| router_k4 | `&dc2` | yosys-abc | 210 | - | - | - | - | 210 | - | - | - | - |  |
| router_k4 | `&dch -f -r` | yosys-abc | 408 | 28 | - | - | - | 408 | 28 | - | - | - |  |
| router_k4 | `&if -v` | yosys-abc | 202 | - | 72 | 246 | 7 | 202 | - | 72 | 246 | 7 |  |
| router_k4 | `&mfs` | mfs-abc | 139 | - | 65 | 204 | 7 | 139 | - | 65 | 204 | 7 |  |
| router_k6 | `&read` | yosys-abc | 257 | - | - | - | - | 257 | - | - | - | - |  |
| router_k6 | `&scorr` | yosys-abc | 257 | - | - | - | - | 257 | - | - | - | - |  |
| router_k6 | `&sweep` | yosys-abc | 257 | - | - | - | - | 257 | - | - | - | - |  |
| router_k6 | `&dc2` | yosys-abc | 210 | - | - | - | - | 210 | - | - | - | - |  |
| router_k6 | `&dch -f -r` | yosys-abc | 408 | 28 | - | - | - | 408 | 28 | - | - | - |  |
| router_k6 | `&if -v` | yosys-abc | 216 | - | 51 | 238 | 5 | 216 | - | 51 | 238 | 5 |  |
| router_k6 | `&mfs` | mfs-abc | 134 | - | 45 | 179 | 5 | 134 | - | 45 | 179 | 5 |  |
| picorv32_xilinx | `&read` | yosys-abc | 4549 | - | - | - | - | 4549 | - | - | - | - |  |
| picorv32_xilinx | `&scorr` | yosys-abc | 4178 | - | - | - | - | 4178 | - | - | - | - |  |
| picorv32_xilinx | `&sweep` | yosys-abc | 4177 | - | - | - | - | 4177 | - | - | - | - |  |
| picorv32_xilinx | `&dc2` | yosys-abc | 3296 | - | - | - | - | 3296 | - | - | - | - |  |
| picorv32_xilinx | `&dch -f -r` | yosys-abc | 5339 | 742 | - | - | - | 5339 | 742 | - | - | - |  |
| picorv32_xilinx | `&if -W 300 -v` | yosys-abc | 3986 | - | 993 | 3920 | 7 | 3986 | - | 993 | 3920 | 7 |  |
| picorv32_xilinx | `&mfs` | yosys-abc | 3837 | - | 990 | 3883 | 7 | 3837 | - | 990 | 3883 | 7 |  |

| Fixture | First pass that differs |
|---|---|
| cavlc_k4 | none |
| cavlc_k6 | `&mfs` |
| ctrl_k4 | none |
| ctrl_k6 | none |
| dec_k4 | none |
| dec_k6 | none |
| edge_cases_k4 | none |
| edge_cases_k6 | none |
| i2c_k4 | `&dch -f -r` |
| i2c_k6 | `&dch -f -r` |
| int2float_k4 | none |
| int2float_k6 | none |
| picorv32_k4 | `&dch -f -r` |
| picorv32_k6 | `&dch -f -r` |
| priority_k4 | none |
| priority_k6 | none |
| router_k4 | none |
| router_k6 | none |
| picorv32_xilinx | none |

mfs-abc agrees with yosys-abc on every pass before `&mfs` on every `<design>_k<K>` fixture, so both start `&mfs` from the same mapping.

| Fixture | yosys-abc s | mfs-abc s | abc-rust s |
|---|---|---|---|
| cavlc_k4 | 0.033 | 0.066 | 0.068 |
| cavlc_k6 | 0.037 | 0.057 | 0.048 |
| ctrl_k4 | 0.014 | 0.020 | 0.005 |
| ctrl_k6 | 0.014 | 0.021 | 0.005 |
| dec_k4 | 0.019 | 0.027 | 0.011 |
| dec_k6 | 0.018 | 0.028 | 0.012 |
| edge_cases_k4 | 0.010 | 0.016 | 0.000 |
| edge_cases_k6 | 0.010 | 0.015 | 0.000 |
| i2c_k4 | 0.049 | 0.070 | 0.065 |
| i2c_k6 | 0.054 | 0.072 | 0.067 |
| int2float_k4 | 0.017 | 0.029 | 0.014 |
| int2float_k6 | 0.018 | 0.026 | 0.012 |
| picorv32_k4 | 0.390 | 0.602 | 0.854 |
| picorv32_k6 | 0.450 | 0.678 | 0.901 |
| priority_k4 | 0.045 | 0.086 | 0.095 |
| priority_k6 | 0.048 | 0.084 | 0.082 |
| router_k4 | 0.021 | 0.033 | 0.019 |
| router_k6 | 0.022 | 0.033 | 0.022 |
| picorv32_xilinx | 0.597 | - | 0.669 |
| Total | 1.869 | 1.963 | 2.948 |
