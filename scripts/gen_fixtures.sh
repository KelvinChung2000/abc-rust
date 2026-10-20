#!/usr/bin/env bash
# Regenerates tests/fixtures/<design>_k<K>/ (abc9 -lut) and tests/fixtures/picorv32_xilinx/ (boxed,
# synth_xilinx -abc9 -dff) from tests/designs with Yosys 0.68 and its yosys-abc.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
designs_dir="$root/tests/designs"
fixtures_dir="$root/tests/fixtures"
expected_sha="38e001a"

version="$(yosys -V)"
if [[ "$version" != *"git sha1 $expected_sha"* ]]; then
    echo "error: fixtures are defined by Yosys git sha $expected_sha, but yosys -V reports: $version" >&2
    exit 1
fi

designs=(
    "ctrl:top" "int2float:top" "router:top" "cavlc:top" "dec:dec" "priority:top"
    "i2c:i2c" "edge_cases:edge_cases" "picorv32:picorv32"
)

# Runs the Yosys script $2 in a fresh scratch dir and copies the files $3.. of the one kept
# abc9 temp dir into tests/fixtures/$1; output.aig becomes abc_output.aig.
generate() {
    local name="$1" script="$2"
    shift 2
    local scratch
    scratch="$(mktemp -d "${TMPDIR:-/tmp}/abc-rust-fixture.XXXXXX")"
    (
        cd "$scratch"
        yosys -q -p "$script"
    )
    local tmp_dirs=("$scratch"/_tmp_yosys-abc-*)
    if [[ ${#tmp_dirs[@]} -ne 1 || ! -d "${tmp_dirs[0]}" ]]; then
        echo "error: expected one _tmp_yosys-abc-* directory in $scratch, found ${#tmp_dirs[@]}" >&2
        exit 1
    fi
    local out="$fixtures_dir/$name"
    rm -rf "$out"
    mkdir -p "$out"
    for file in "$@"; do
        if [[ "$file" == output.aig ]]; then
            cp "${tmp_dirs[0]}/output.aig" "$out/abc_output.aig"
        else
            cp "${tmp_dirs[0]}/$file" "$out/$file"
        fi
    done
    rm -rf "$scratch"
    echo "wrote $out"
}

for entry in "${designs[@]}"; do
    design="${entry%%:*}"
    top="${entry##*:}"
    for k in 4 6; do
        generate "${design}_k$k" \
            "read_verilog $designs_dir/$design.v; hierarchy -top $top; synth -flatten -noabc;
             scratchpad -set abc9.nocleanup 1; scratchpad -set abc9.verify 0;
             abc9 -lut $k -script +&if,-v" \
            lutdefs.txt input.box input.xaig abc.script output.aig
    done
done

# A boxed XAIG (carry, flop and black-box RAM boxes, flop classes and inits) and its LUT library.
generate picorv32_xilinx \
    "read_verilog $designs_dir/picorv32.v; hierarchy -top picorv32;
     scratchpad -set abc9.nocleanup 1; scratchpad -set abc9.verify 0;
     synth_xilinx -flatten -abc9 -dff" \
    input.lut input.box input.xaig abc.script
