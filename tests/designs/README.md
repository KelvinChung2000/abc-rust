# Test designs

| Design | Top | Source | Licence |
|---|---|---|---|
| `ctrl`, `int2float`, `router`, `cavlc`, `priority` | `top` | EPFL combinational benchmarks, `random_control/`, [lsils/benchmarks](https://github.com/lsils/benchmarks) commit `82d8cc6910419298e713a46644ed59fd3df53038` | MIT, `LICENSE.epfl` |
| `dec` | `dec` | as above | MIT, `LICENSE.epfl` |
| `i2c` | `i2c` | as above | MIT, `LICENSE.epfl` |
| `picorv32` | `picorv32` | `picorv32.v` from [YosysHQ/picorv32](https://github.com/YosysHQ/picorv32) commit `ef203c2b0a3fb793280f5114941416c425c5b461` | ISC, `LICENSE.picorv32` (the repository's `COPYING`) |
| `edge_cases` | `edge_cases` | written for abc-rust: constant CO, CI pass-through, complemented CI, complemented AND shared by two COs, unused input | same as abc-rust |

The files are vendored unchanged. `scripts/gen_fixtures.sh` turns each design into `tests/fixtures/<design>_k<K>/` for K in {4, 6} with Yosys 0.68 (git sha `38e001a6ff74ca434bf4cc02c053f53619160ab0`) and its bundled `yosys-abc`.
