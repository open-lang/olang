#!/bin/bash
# The compiler against `olang run` and C++ on the same programs: the
# cross-language suite's benchmarks the compiler takes, and this folder's
# own. Each prints CHECK and MS (its own timing of the measured part);
# the checksums must agree. Median of 5 runs (`olang run`: 3), ms.
#
#   olang-aot/bench/run.sh [--record | --gate] [bench...]
#
# --record writes the native and C++ times to baseline-HOST.txt beside
# this script (HOST is `hostname -s`), the numbers --gate compares with.
# With benches named it replaces their lines and keeps the others.
# --gate fails (exit 1) when checksums differ or a bench is slower than
# its baseline relative to C++ measured in the same run: native time over
# C++ time times the baseline's ratio, by more than BENCH_TOLERANCE percent
# (10) plus BENCH_SLACK_MS (2, for the short ones). Comparing with C++
# from the same run keeps a busy machine from failing the gate, and a
# bench over the limit is timed again, up to twice, native and C++ in
# turns: it fails when it is too slow every time. Those further timings,
# and all of --record's, wait for the machine to be quiet: at most
# BENCH_QUIET_THREADS (an eighth of them) busy with anything else, for up
# to BENCH_WAIT_S seconds (900) in the whole run, on Linux. Times are only
# comparable on the machine that recorded them, so a host with no baseline
# fails the gate.
#
# Needs a release build of olang-aot (OLANG_AOT overrides its path),
# `olang` on PATH, and clang++.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
aot="${OLANG_AOT:-$root/target/release/olang-aot}"
xlang="$root/benchmarks/xlang/src"
tolerance="${BENCH_TOLERANCE:-10}"
slack_ms="${BENCH_SLACK_MS:-2}"
baseline="$here/baseline-$(hostname -s).txt"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

mode=""
case "${1:-}" in
    --record | --gate) mode="${1#--}"; shift ;;
esac
benches=("$@")
named=$(($# > 0))
[ ${#benches[@]} -gt 0 ] || benches=(fib collatz nbody sieve matmul wordfreq kmeans strbuild particles groupby)

if [ "$mode" = gate ] && [ ! -f "$baseline" ]; then
    echo "bench gate: no baseline for this host ($baseline); record one with --record" >&2
    exit 1
fi

median() { sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}'; }
times() { # cmd reps -> "check median"
    local check="" ms=()
    for _ in $(seq "$2"); do
        local out
        out="$($1)"
        check="$(sed -n 's/^CHECK //p' <<<"$out")"
        ms+=("$(sed -n 's/^MS //p' <<<"$out")")
    done
    echo "$check $(printf '%s\n' "${ms[@]}" | median)"
}
# a bench's native and C++ times again, in turns -> "native C++", medians of 5
again() { # bench
    local native="" cpp=""
    for _ in 1 2 3 4 5; do
        native+="$("$work/$1" | sed -n 's/^MS //p')"$'\n'
        cpp+="$("$work/$1-cpp" | sed -n 's/^MS //p')"$'\n'
    done
    echo "$(printf '%s' "$native" | median) $(printf '%s' "$cpp" | median)"
}
# how many of the machine's threads were busy over half a second; nothing
# where /proc/stat can't say
busy_threads() {
    [ -r /proc/stat ] || return 0
    { head -1 /proc/stat; sleep 0.5; head -1 /proc/stat; } | awk -v n="$(nproc)" '
        { all = 0; for (i = 2; i <= 9; i++) all += $i; idle = $5 + $6 }
        NR == 1 { all1 = all; idle1 = idle }
        NR == 2 && all > all1 { printf "%.0f", n * (1 - (idle - idle1) / (all - all1)) }'
}
wait_until=""
wait_for_quiet() {
    local busy quiet said=""
    quiet="${BENCH_QUIET_THREADS:-$(($(nproc 2>/dev/null || echo 8) / 8))}"
    while busy="$(busy_threads)" && [ -n "$busy" ] && [ "$busy" -gt "$quiet" ]; do
        wait_until="${wait_until:-$((SECONDS + ${BENCH_WAIT_S:-900}))}"
        if [ "$SECONDS" -ge "$wait_until" ]; then
            echo "bench: timing on a busy machine ($busy threads)" >&2
            return 0
        fi
        [ -n "$said" ] || echo "bench: waiting for the machine to be quiet ($busy threads busy)" >&2
        said=1
        sleep 2
    done
}
# the baseline's native time scaled by how C++ ran this time
expected() { awk -v w="$was" -v wc="$was_cpp" -v c="$1" 'BEGIN { printf "%.0f", (wc > 0 ? w * c / wc : w) }'; }
too_slow() { # native expected
    awk -v t="$1" -v e="$2" -v p="$tolerance" -v s="$slack_ms" 'BEGIN { exit !(t > e * (1 + p / 100) + s) }'
}
base_of() { awk -v b="$1" '$1 == b { print $2, $3 }' "$baseline"; }

failed=0
recorded=()
printf '%-10s %10s %10s %7s %12s  %s\n' bench olang-aot "C++" ratio "olang run" checks
for b in "${benches[@]}"; do
    dir="$xlang"
    [ -f "$here/$b.ol" ] && dir="$here"
    "$aot" build "$dir/$b.ol" -o "$work/$b" -O3
    clang++ -O3 -std=c++17 -ffp-contract=off "$dir/$b.cpp" -o "$work/$b-cpp"
    [ "$mode" != record ] || wait_for_quiet
    read -r ca ta <<<"$(times "$work/$b" 5)"
    read -r cc tc <<<"$(times "$work/$b-cpp" 5)"
    read -r co to <<<"$(times "olang run $dir/$b.ol" 3)"
    agree="agree"
    if [ "$ca" != "$cc" ] || [ "$ca" != "$co" ]; then
        agree="DIFFER ($ca / $cc / $co)"
        failed=1
    fi
    ratio="$(awk -v a="$ta" -v c="$tc" 'BEGIN { if (c > 0) printf "%.1fx", a / c; else print "-" }')"
    note=""
    if [ "$mode" = gate ]; then
        read -r was was_cpp <<<"$(base_of "$b")"
        if [ -z "${was:-}" ] || [ -z "${was_cpp:-}" ]; then
            note="  no baseline"
        else
            expect="$(expected "$tc")"
            if too_slow "$ta" "$expect"; then
                note="  SLOWER: expected about $expect (baseline $was at C++ $was_cpp)"
                for _ in 1 2; do
                    wait_for_quiet
                    read -r t2 c2 <<<"$(again "$b")"
                    e2="$(expected "$c2")"
                    note+=", then $t2 for $e2"
                    if ! too_slow "$t2" "$e2"; then
                        note="  expected about $expect; timed again: $t2, expected about $e2"
                        break
                    fi
                done
                case "$note" in *SLOWER*) failed=1 ;; esac
            else
                note="  expected about $expect"
            fi
        fi
    fi
    printf '%-10s %10s %10s %7s %12s  %s%s\n' "$b" "$ta" "$tc" "$ratio" "$to" "$agree" "$note"
    recorded+=("$b $ta $tc")
done

if [ "$mode" = record ]; then
    stamp="recorded $(date +%F) at $(git -C "$root" rev-parse --short HEAD)"
    if [ "$named" = 1 ] && [ -f "$baseline" ]; then
        # the benches named, each under a line saying when; the rest stays
        kept="$(awk -v names="${benches[*]}" '
            BEGIN { n = split(names, list, " "); for (i = 1; i <= n; i++) gone[list[i]] = 1 }
            $1 == "#" && $2 in gone { next }
            !($1 in gone)' "$baseline")"
        {
            printf '%s\n' "$kept"
            for line in "${recorded[@]}"; do
                printf '# %s %s\n%s\n' "${line%% *}" "$stamp" "$line"
            done
        } >"$baseline"
    else
        {
            echo "# bench, native ms, C++ ms, medians of 5, $stamp"
            printf '%s\n' "${recorded[@]}"
        } >"$baseline"
    fi
    echo "recorded $baseline"
fi
if [ "$mode" = gate ]; then
    if [ "$failed" = 1 ]; then
        echo "bench gate: FAILED"
        exit 1
    fi
    echo "bench gate: passed"
fi
