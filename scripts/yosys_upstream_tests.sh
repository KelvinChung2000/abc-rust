#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat >&2 <<'EOF'
usage: yosys_upstream_tests.sh --yosys-src DIR --yosys-bindir DIR --abc-rust FILE --expected DIR
                               [--exact | --record] [--jobs N]

Runs the abc9 test directories of a Yosys source tree twice, once with yosys-abc and once
with every abc9 call sent to abc-rust, and fails when a test passes with yosys-abc, fails
with abc-rust and is not listed in DIR/abc-rust.txt. --exact also fails when that list has
stale entries or the yosys-abc failures differ from DIR/control.txt. --record rewrites both.
EOF
    exit 2
}

yosys_src="" yosys_bindir="" abc_rust="" expected="" mode="subset" jobs="$(nproc)"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --yosys-src) yosys_src="$(realpath "$2")"; shift 2 ;;
        --yosys-bindir) yosys_bindir="$(realpath "$2")"; shift 2 ;;
        --abc-rust) abc_rust="$(realpath "$2")"; shift 2 ;;
        --expected) expected="$(realpath -m "$2")"; shift 2 ;;
        --exact) mode="exact"; shift ;;
        --record) mode="record"; shift ;;
        --jobs) jobs="$2"; shift 2 ;;
        *) usage ;;
    esac
done
[[ -n "$yosys_src" && -n "$yosys_bindir" && -n "$abc_rust" && -n "$expected" ]] || usage
if [[ "$mode" != "record" && ! -f "$expected/abc-rust.txt" ]]; then
    echo "error: $expected/abc-rust.txt does not exist; create it with --record" >&2
    exit 1
fi

test_dirs=(
    simple_abc9 techmap various arch
    arch/analogdevices arch/anlogic arch/ecp5 arch/efinix arch/fabulous arch/gatemate
    arch/gowin arch/ice40 arch/intel_alm arch/machxo2 arch/microchip arch/nanoxplore
    arch/nexus arch/quicklogic/pp3 arch/quicklogic/qlf_k6n10f arch/xilinx
)

src_sha="$(git -C "$yosys_src" rev-parse HEAD)"
version="$("$yosys_bindir/yosys" -V)"
if [[ "$version" != *"git sha1 ${src_sha:0:7}"* ]]; then
    echo "error: $yosys_src is at $src_sha, but $yosys_bindir/yosys -V reports: $version" >&2
    exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/abc-rust-upstream.XXXXXX")"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

make_bindir() {
    local bin="$work/$1-bin" abc_exe="$2"
    mkdir -p "$bin"
    cp "$yosys_bindir/yosys" "$bin/yosys"
    ln -s "$("$yosys_bindir/yosys-config" --datdir)" "$bin/share"
    for tool in yosys-config yosys-filterlib yosys-smtbmc yosys-witness; do
        ln -s "$yosys_bindir/$tool" "$bin/$tool"
    done
    cp "$abc_exe" "$bin/yosys-abc"
    printf '%s\n' "$bin"
}

run_suite() {
    local name="$1" bin="$2"
    local failures="$work/$name.failures" total=0
    : > "$failures"
    for dir in "${test_dirs[@]}"; do
        local path="$yosys_src/tests/$dir"
        find "$path" -maxdepth 1 -name '*.result' -delete
        (cd "$path" && python3 generate_mk.py > /dev/null)
        make -C "$path" -k -j "$jobs" BUILD_DIR="$bin" > "$work/$name.$(tr / _ <<< "$dir").log" 2>&1
        local results=("$path"/*.result)
        if [[ ! -e "${results[0]}" ]]; then
            echo "error: no test results in tests/$dir for the $name run" >&2
            exit 1
        fi
        total=$((total + ${#results[@]}))
        for result in "${results[@]}"; do
            if [[ "$(< "$result")" == "FAIL" ]]; then
                local test_name="${result#"$yosys_src/tests/"}"
                printf '%s\n' "${test_name%.result}" >> "$failures"
            fi
        done
    done
    sort -o "$failures" "$failures"
    if [[ "$(wc -l < "$failures")" -eq "$total" ]]; then
        echo "error: all $total tests failed in the $name run; see $work/$name.*.log" >&2
        exit 1
    fi
    printf '%s\n' "$failures"
}

export ABC_RUST="$abc_rust" ABC_REAL="$yosys_bindir/yosys-abc" ABC_DISPATCH_LOG="$work/dispatch.log"
: > "$ABC_DISPATCH_LOG"

control_failures="$(run_suite control "$(make_bindir control "$yosys_bindir/yosys-abc")")"
rust_failures="$(run_suite abc-rust "$(make_bindir abc-rust "$script_dir/yosys_abc_dispatch.sh")")"

abc_rust_calls="$(grep -c '^abc-rust ' "$ABC_DISPATCH_LOG" || true)"
if [[ "$abc_rust_calls" -eq 0 ]]; then
    echo "error: no abc9 call reached abc-rust; see $ABC_DISPATCH_LOG" >&2
    exit 1
fi

regressions="$work/regressions"
comm -13 "$control_failures" "$rust_failures" > "$regressions"
echo "control failures: $(wc -l < "$control_failures"), abc-rust failures: $(wc -l < "$rust_failures"), abc-rust calls: $abc_rust_calls"
echo "logs: $work"

if [[ "$mode" == "record" ]]; then
    mkdir -p "$expected"
    cp "$regressions" "$expected/abc-rust.txt"
    cp "$control_failures" "$expected/control.txt"
    echo "recorded $(wc -l < "$regressions") abc-rust and $(wc -l < "$control_failures") control failures in $expected"
    exit 0
fi

unexpected="$(comm -23 "$regressions" <(sort "$expected/abc-rust.txt"))"
stale="$(comm -13 "$regressions" <(sort "$expected/abc-rust.txt"))"
status=0
if [[ -n "$unexpected" ]]; then
    echo "error: tests that pass with yosys-abc and fail with abc-rust:" >&2
    printf '%s\n' "$unexpected" >&2
    status=1
fi
if [[ "$mode" == "exact" && -n "$stale" ]]; then
    echo "error: tests listed in $expected/abc-rust.txt that no longer fail only with abc-rust:" >&2
    printf '%s\n' "$stale" >&2
    status=1
fi
if [[ "$mode" == "exact" ]] && ! diff -u "$expected/control.txt" "$control_failures" >&2; then
    echo "error: yosys-abc failures differ from $expected/control.txt" >&2
    status=1
fi
exit "$status"
