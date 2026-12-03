#!/usr/bin/env bash
set -euo pipefail
: "${ABC_RUST:?ABC_RUST must name the abc-rust binary}"
: "${ABC_REAL:?ABC_REAL must name the yosys-abc binary}"
: "${ABC_DISPATCH_LOG:?ABC_DISPATCH_LOG must name the routing log}"

args=("$@")
script=""
for ((i = 0; i + 1 < ${#args[@]}; i++)); do
    if [[ "${args[i]}" == "-f" ]]; then
        script="${args[i + 1]}"
    fi
done

if [[ -n "$script" && -e "$(dirname "$script")/input.xaig" ]]; then
    printf 'abc-rust %s\n' "$script" >> "$ABC_DISPATCH_LOG"
    exec "$ABC_RUST" "$@"
fi
printf 'yosys-abc %s\n' "${script:-$*}" >> "$ABC_DISPATCH_LOG"
exec "$ABC_REAL" "$@"
