#!/bin/bash
# The compiler's gate: what must pass before a change goes onto `main`.
#
#   olang-aot/tools/gate.sh [-j N] [--sanitize] [--bench]
#
#   1. the builds the checks run: olang (fasttest), olang-aot and its boxed
#      runtime (release, whole and lean), copied to .bin/aot/ at once so
#      another worktree's build into a shared target cannot swap them
#      mid-gate
#   2. cargo test -p olang-aot, with OLANG_AOT_RUNTIME set to that runtime
#      (a test binary in target/debug finds no runtime beside itself)
#   3. the differential harness (differential.sh): olang's tests, examples
#      and documentation, native against `olang run`
#   4. with --sanitize only: the harness again with every case built under
#      ASan and UBSan and checked for leaks (`differential.sh --sanitize`,
#      olang-aot's tests/programs included). It takes about as long again
#      as step 3; run it before a change to the runtime, the C the
#      compiler writes, or memory ownership goes onto `main`.
#   5. with --bench only: the bench gate (`bench/run.sh --gate`), native
#      times against this host's recorded baseline; run it before a change
#      meant to make code faster, or one that could make it slower.
#
# -j goes to the differential harness.

set -eu
sanitize=""
bench=""
diff_args=()
for a in "$@"; do
    case "$a" in
        --sanitize) sanitize=1 ;;
        --bench) bench=1 ;;
        *) diff_args+=("$a") ;;
    esac
done
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"

# The worktree's own target: worktrees on different branches share crate
# names and versions, and a shared target has mixed one's olang-ext into
# another's olang.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
# Temporary files (the tests' and the harness's binaries, 100 MB and more
# each when boxed) under the target folder: /tmp may be a memory-backed
# folder other work fills.
export TMPDIR="$CARGO_TARGET_DIR/tmp"
mkdir -p "$TMPDIR"

# olang's build script embeds the browser runtimes from the target folder.
# When they are not built it watches files that do not exist, and cargo
# then recompiles olang in every build below. An empty stand-in embeds the
# same nothing and lets cargo see olang as fresh. Set on the cargo commands
# only, so the harness below runs in the environment the gate was given.
wasm_env=()
for pair in "OLANG_WASM:wasm32-unknown-unknown/release/olang_playground.wasm" "OLANG_WASM_FULL:wasm-full/olang.wasm"; do
    var="${pair%%:*}"
    if [ -z "${!var:-}" ] && [ ! -f "$CARGO_TARGET_DIR/${pair#*:}" ]; then
        stand_in="$CARGO_TARGET_DIR/no-browser-runtime.wasm"
        # made once: a new modification time would be a change to cargo
        [ -f "$stand_in" ] || : >"$stand_in"
        wasm_env+=("$var=$stand_in")
    fi
done
build_env() { env ${wasm_env[@]+"${wasm_env[@]}"} "$@"; }
cargo_cmd() { build_env cargo "$@"; }

step() { printf '\n== %s\n' "$*"; }

cd "$root"
step "builds"
mkdir -p .bin/aot
cargo_cmd build --profile fasttest -p olang
cp "$CARGO_TARGET_DIR/fasttest/olang" .bin/aot/olang
cargo_cmd build -p olang-aot --release
cp "$CARGO_TARGET_DIR/release/olang-aot" .bin/aot/olang-aot
# the lean runtime (no gui or toad) first: both build to the same file,
# and the whole one is what target/release keeps
cargo_cmd build -p olang-aot-runtime --release --no-default-features
cp "$CARGO_TARGET_DIR/release/libolang_aot_runtime.a" .bin/aot/libolang_aot_runtime_lean.a
cargo_cmd build -p olang-aot-runtime --release
cp "$CARGO_TARGET_DIR/release/libolang_aot_runtime.a" .bin/aot/libolang_aot_runtime.a

step "cargo test -p olang-aot"
OLANG_AOT_RUNTIME="$root/.bin/aot/libolang_aot_runtime.a" cargo_cmd test -p olang-aot

step "differential"
OLANG="$root/.bin/aot/olang" OLANG_AOT="$root/.bin/aot/olang-aot" "$here/differential.sh" ${diff_args[@]+"${diff_args[@]}"}

if [ -n "$sanitize" ]; then
    step "differential --sanitize"
    OLANG="$root/.bin/aot/olang" OLANG_AOT="$root/.bin/aot/olang-aot" "$here/differential.sh" --sanitize \
        ${diff_args[@]+"${diff_args[@]}"}
fi

if [ -n "$bench" ]; then
    step "bench gate"
    PATH="$root/.bin/aot:$PATH" OLANG_AOT="$root/.bin/aot/olang-aot" \
        OLANG_AOT_RUNTIME="$root/.bin/aot/libolang_aot_runtime.a" flock /tmp/aot-bench.lock "$root/olang-aot/bench/run.sh" --gate
fi

step "gate passed"
