#!/bin/bash
# The differential harness: every program in olang's own corpus is run
# under `olang run` and as an olang-aot binary, and the two must agree
# byte for byte on stdout, stderr and exit status.
#
#   olang-aot/tools/differential.sh [-j N] [--only TEXT] [--keep] [--list]
#                                   [--sanitize] [--corpus DIR] [--shard K/N]
#
#   -j N        cases at once (default: half the cores)
#   --only TEXT run only the cases whose label contains TEXT
#   --keep      keep the work folder: every case's outputs, and a failing
#               case's binary and folders
#   --list      print the cases and stop
#   --sanitize  build every case with tools/cc-sanitize.sh (ASan and
#               UBSan, boxed binaries included) and check for leaks; the
#               corpus also takes olang-aot/tests/programs (an uncaught
#               error compared by message and line, see error-key.pl)
#   --corpus DIR  the programs DIR/*.ol (each run in DIR) instead of the
#               corpus below, labelled with DIR's name (tools/fuzz.py);
#               an uncaught error compared by message and line
#   --shard K/N  run only every Nth case, from the Kth (1 to N), so that N
#               machines share the corpus
#
# The corpus, rebuilt from the tree on every run:
#   compat/...   tests/compat/programs: one program per Stable area
#   examples/... the programs examples/run_all.ol runs, with its arguments
#                and its skips
#   docs/...     every runnable ```olang block that tests/doc_examples_test.rs
#                checks (README.md and the book), each as its own program
#
# Each case runs in a fresh copy of its folder, with stdin from /dev/null.
# `olang run` runs twice: a program whose two runs disagree (time, random,
# addresses) is compared again with every run of digits masked, and is
# reported as unstable, not compared, if even that differs. Programs that
# print timings are listed in differential-masked.txt and always masked. A program
# olang will not parse agrees when olang-aot refuses it with a parse
# error. Any other program olang-aot will not build is a failure.
#
# Known differences live in olang-aot/tools/differential-known.txt, one per
# line: the label, then why, and what will remove it. A known
# case still runs; it fails the gate only if it is not listed. A listed
# case that now agrees is reported so its line can go.
#
# Exit status: 0 when every case agrees or is listed, 1 otherwise.
#
# Tools (override with the variables):
#   OLANG      the olang built from this tree (default: .bin/olang at the
#              repository root)
#   OLANG_AOT  the olang-aot release build (default: release/olang-aot in
#              $CARGO_TARGET_DIR, else target/); the boxed runtime
#              libolang_aot_runtime.a must sit beside it
#   DIFF_TIMEOUT_S  seconds a run may take (default 60); a build gets 5x
#   DIFF_BUILD_FLAGS  more arguments for `olang-aot build`
#   DIFF_TMP   the folder for the work folder and temporary files
#              (default: tmp/ in the target folder, not /tmp)
#
# --sanitize: a sanitizer's report goes to its own file (ASan's and
# UBSan's log_path), not to stderr, so the comparison with `olang run`
# still holds; a case with any report fails as `sanitize`, whatever its
# output. Leaks: on Linux, LeakSanitizer (ASAN_OPTIONS=detect_leaks=1),
# counted only for a run that exits 0 (one stopped by an olang error
# leaves what its frames held); on macOS, where LeakSanitizer is not
# supported, `leaks --atExit` over a second, plain build when the `leaks`
# tool is there, for the same runs. A case that fails
# the same way for a known reason is listed in
# differential-sanitize-known.txt (same format as differential-known.txt);
# output differences are still held to differential-known.txt. The run
# limit is 3x DIFF_TIMEOUT_S under the sanitizers.

set -u
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
timeout_s="${DIFF_TIMEOUT_S:-60}"

# ---- one case (run by the workers below) ---------------------------------

# run with a time limit: perl's alarm, then the program's own exit status
# (142 on timeout)
limited() {
    local secs=$1; shift
    perl -e 'alarm shift; exec @ARGV or exit 127' "$secs" "$@"
}

# run_into OUTPREFIX DIR CMD...: run CMD in DIR, keep stdout, stderr, status
run_into() {
    local prefix=$1 dir=$2; shift 2
    (cd "$dir" && limited "$timeout_s" "$@" </dev/null >"$prefix.out" 2>"$prefix.err")
    echo $? >"$prefix.code"
}

# mask FROM TO: FROM's outputs with every run of digits made one 0
mask() {
    # a case listed with `spaces` (timings padded to their width) also
    # has every run of spaces made one
    local expr='s/[0-9]+/0/g'
    grep -q spaces "$(dirname "$1")/masked" 2>/dev/null && expr='s/[0-9]+/0/g; s/ +/ /g'
    sed -E "$expr" "$1.out" >"$2.out"
    sed -E "$expr" "$1.err" >"$2.err"
    cp "$1.code" "$2.code"
}

same_run() {
    cmp -s "$1.out" "$2.out" && cmp -s "$1.code" "$2.code" || return 1
    cmp -s "$1.err" "$2.err" && return 0
    # an uncaught error: olang run prints a report with the source, a
    # native binary "Error: ..." and "at FILE:LINE". Cases marked
    # loose_errors compare the message and line (error-key.pl)
    [ -f "$(dirname "$1")/loose_errors" ] && [ "$(cat "$1.code")" != 0 ] || return 1
    local a b
    a=$(perl "$here/error-key.pl" <"$1.err")
    b=$(perl "$here/error-key.pl" <"$2.err")
    # a report without a line (olang names none) matches any line
    case "$a" in *" | ") b="${b% | *} | " ;; esac
    case "$b" in *" | ") a="${a% | *} | " ;; esac
    [ "$a" = "$b" ] && [ "$a" != " | " ]
}

one_case() {
    local case_dir=$1
    local src file args
    src=$(cat "$case_dir/src")
    file=$(cat "$case_dir/file")
    args=$(cat "$case_dir/args")
    # the folder, inside the copy, the case runs in
    local sub=""
    [ -f "$case_dir/cwd" ] && sub="/$(cat "$case_dir/cwd")"
    for copy in c1 c2 c3 c4; do
        mkdir -p "$case_dir/$copy"
        cp -R "$src/." "$case_dir/$copy/"
    done
    # shellcheck disable=SC2086
    run_into "$case_dir/olang1" "$case_dir/c1$sub" "$OLANG" run "$file" $args
    # a program olang run itself does not finish is not compared
    if [ -n "${DIFF_SLOW_SKIP:-}" ] && [ "$(cat "$case_dir/olang1.code")" = 142 ]; then
        echo slow >"$case_dir/status"
        rm -rf "$case_dir/c1" "$case_dir/c2" "$case_dir/c3" "$case_dir/c4"
        return
    fi
    # shellcheck disable=SC2086
    run_into "$case_dir/olang2" "$case_dir/c2$sub" "$OLANG" run "$file" $args
    # a program whose runs differ only in numbers (timings, counts of
    # work done) is compared with its digits masked
    local compare=olang1
    if [ -f "$case_dir/masked" ] || ! same_run "$case_dir/olang1" "$case_dir/olang2"; then
        mask "$case_dir/olang1" "$case_dir/olang1.masked"
        mask "$case_dir/olang2" "$case_dir/olang2.masked"
        if ! same_run "$case_dir/olang1.masked" "$case_dir/olang2.masked"; then
            echo unstable >"$case_dir/status"
            return
        fi
        compare=olang1.masked
    fi
    # shellcheck disable=SC2086
    (cd "$case_dir/c3$sub" && limited $((timeout_s * 5)) "$OLANG_AOT" build "$file" -o "$case_dir/exe" ${DIFF_BUILD_FLAGS:-} \
        </dev/null >"$case_dir/build.log" 2>&1)
    if [ $? -ne 0 ]; then
        # a program olang will not parse must not build either
        if [ "$(cat "$case_dir/olang1.code")" != 0 ] && grep -q 'Parse Error' "$case_dir/olang1.err" \
            && grep -q 'parse error' "$case_dir/build.log"; then
            echo agree >"$case_dir/status"
        else
            echo build >"$case_dir/status"
        fi
        return
    fi
    if [ -n "${DIFF_SANITIZE:-}" ]; then
        # reports to files, so stdout and stderr compare as usual
        sanitized_run() {
            # shellcheck disable=SC2086
            ASAN_OPTIONS="detect_leaks=$1:log_path=$case_dir/sanitizer:exitcode=86" \
                UBSAN_OPTIONS="print_stacktrace=1:log_path=$case_dir/sanitizer:exitcode=87" \
                LSAN_OPTIONS="exitcode=88" \
                timeout_s=$((timeout_s * 3)) run_into "$case_dir/native" "$case_dir/c4$sub" "$case_dir/exe" $args
        }
        sanitized_run "$DIFF_LSAN"
        if ls "$case_dir"/sanitizer.* >/dev/null 2>&1; then
            cat "$case_dir"/sanitizer.* >"$case_dir/sanitizer.log"
            rm -f "$case_dir"/sanitizer.[0-9]*
            if [ "$(cat "$case_dir/native.code")" = 88 ]; then
                # only leaks (LeakSanitizer's exit status hides the
                # program's): run again without the leak check for the
                # real outputs. A program stopped by an olang error exits
                # holding what its frames held: its leaks do not count.
                mv "$case_dir/sanitizer.log" "$case_dir/sanitizer-leaks.log"
                rm -rf "$case_dir/c4"
                mkdir -p "$case_dir/c4"
                cp -R "$src/." "$case_dir/c4/"
                sanitized_run 0
                if ls "$case_dir"/sanitizer.* >/dev/null 2>&1; then
                    cat "$case_dir"/sanitizer.* >"$case_dir/sanitizer.log"
                    rm -f "$case_dir"/sanitizer.[0-9]*
                fi
                [ "$(cat "$case_dir/native.code")" = 0 ] && cat "$case_dir/sanitizer-leaks.log" >>"$case_dir/sanitizer.log"
            fi
        fi
        # as on Linux, a program stopped by an olang error exits holding
        # what its frames held: only one that exits 0 is looked at
        if [ -n "${DIFF_MAC_LEAKS:-}" ] && [ "$(cat "$case_dir/native.code")" = 0 ]; then
            mkdir -p "$case_dir/c5"
            cp -R "$src/." "$case_dir/c5/"
            (cd "$case_dir/c3$sub" && CC=cc limited $((timeout_s * 5)) "$OLANG_AOT" build "$file" -o "$case_dir/exe.plain" \
                </dev/null >>"$case_dir/build.log" 2>&1)
            # shellcheck disable=SC2086
            if ! (cd "$case_dir/c5$sub" && limited $((timeout_s * 3)) leaks --atExit -- "$case_dir/exe.plain" $args \
                </dev/null >"$case_dir/leaks.log" 2>&1); then
                grep -q 'leaks for [1-9]' "$case_dir/leaks.log" && cat "$case_dir/leaks.log" >>"$case_dir/sanitizer.log"
            fi
        fi
    else
        # shellcheck disable=SC2086
        run_into "$case_dir/native" "$case_dir/c4$sub" "$case_dir/exe" $args
    fi
    if [ $compare = olang1.masked ]; then
        mask "$case_dir/native" "$case_dir/native.masked"
        same_run "$case_dir/olang1.masked" "$case_dir/native.masked"
    else
        same_run "$case_dir/olang1" "$case_dir/native"
    fi
    if [ $? -eq 0 ]; then
        echo agree >"$case_dir/status"
    else
        case "$(cat "$case_dir/native.code")" in
            142) echo timeout ;;
            13[0-9]) echo crash ;;
            *) echo differ ;;
        esac >"$case_dir/status"
        echo "$compare" >"$case_dir/compared"
    fi
    # a sanitizer report fails the case whatever the output; what the
    # output did is kept as its outcome
    if [ -s "$case_dir/sanitizer.log" ]; then
        mv "$case_dir/status" "$case_dir/outcome"
        echo sanitize >"$case_dir/status"
    fi
    # a boxed binary is 100 MB or more: keep one only for a failing case,
    # and only with --keep
    if [ -z "${DIFF_KEEP:-}" ] || [ "$(cat "$case_dir/status")" = agree ]; then
        rm -rf "$case_dir/exe" "$case_dir/exe.dSYM" "$case_dir/exe.debug" "$case_dir/exe.plain" \
            "$case_dir/exe.plain.dSYM" "$case_dir/exe.plain.debug" "$case_dir/c1" "$case_dir/c2" \
            "$case_dir/c3" "$case_dir/c4" "$case_dir/c5"
    fi
}

if [ "${1:-}" = "--one" ]; then
    one_case "$2"
    exit 0
fi

# ---- options ----------------------------------------------------------------

cores=$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)
jobs=$(( cores / 2 > 4 ? 4 : cores / 2 > 0 ? cores / 2 : 1 ))
only=""
keep=""
list_only=""
sanitize=""
corpus_dir=""
shard=1
shards=1
while [ $# -gt 0 ]; do
    case "$1" in
        -j) jobs=$2; shift 2 ;;
        --only) only=$2; shift 2 ;;
        --keep) keep=1; shift ;;
        --list) list_only=1; shift ;;
        --sanitize) sanitize=1; shift ;;
        --corpus) corpus_dir=$(cd "$2" && pwd); shift 2 ;;
        --shard)
            shard=${2%%/*}; shards=${2##*/}
            case "$2" in [1-9]*/[1-9]*) ;; *) shard=0 ;; esac
            case "$shard$shards" in *[!0-9]*) shard=0 ;; esac
            if [ "$2" != "$shard/$shards" ] || [ "$shard" -lt 1 ] || [ "$shard" -gt "$shards" ]; then
                echo "differential: --shard takes K/N with K from 1 to N, such as 2/4" >&2
                exit 2
            fi
            shift 2 ;;
        *) sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
    esac
done

export OLANG="${OLANG:-$root/.bin/olang}"
target="${CARGO_TARGET_DIR:-$root/target}"
export OLANG_AOT="${OLANG_AOT:-$target/release/olang-aot}"
for tool in "$OLANG" "$OLANG_AOT"; do
    if [ ! -x "$tool" ]; then
        echo "differential: $tool is missing (see the header of $0)" >&2
        exit 2
    fi
done
export DIFF_TIMEOUT_S="$timeout_s"
[ -n "$keep" ] && export DIFF_KEEP=1
if [ -n "$sanitize" ]; then
    export DIFF_SANITIZE=1
    export CC="$here/cc-sanitize.sh"
    if [ "$(uname)" = Darwin ]; then
        # LeakSanitizer does not run on macOS: `leaks` does the leak check
        export DIFF_LSAN=0
        command -v leaks >/dev/null 2>&1 && export DIFF_MAC_LEAKS=1
    else
        export DIFF_LSAN=1
    fi
fi

# the work folder and every temporary file under the target folder (or
# DIFF_TMP): binaries are 100 MB and more, and /tmp may be memory
export TMPDIR="${DIFF_TMP:-$target/tmp}"
mkdir -p "$TMPDIR"
work=$(mktemp -d "$TMPDIR/olang-aot-differential.XXXXXX")
# a killed run (Ctrl-C, timeout, the OOM killer's TERM) removes its work
# folder too: it holds every case's copy and binary
cleanup() { [ -n "${keep:-}" ] && [ "$1" = 0 ] || rm -rf "$work"; }
trap 'cleanup $?' EXIT
# Signals reach the script only between commands, so the workers run in
# the background (`& wait`), and a signal stops every one of them first.
killtree() {
    local c
    for c in $(pgrep -P "$1"); do
        killtree "$c"
        kill -TERM "$c" 2>/dev/null
    done
}
trap 'killtree $$; wait; exit 130' INT
trap 'killtree $$; wait; exit 143' TERM
# the compilers' own temporary files go in it as well
export TMPDIR="$work/tmp"
mkdir -p "$TMPDIR"
cases="$work/cases"
mkdir -p "$cases"
count=0
seen=0

# add_case LABEL SRC_DIR FILE [ARGS [loose]]: SRC_DIR is copied for every
# run; `loose` compares an uncaught error by message and line
add_case() {
    case "$1" in *"$only"*) ;; *) return ;; esac
    seen=$((seen + 1))
    [ $(((seen - 1) % shards + 1)) -eq "$shard" ] || return 0
    count=$((count + 1))
    local d="$cases/$(printf '%04d' $count)"
    mkdir -p "$d"
    printf '%s' "$1" >"$d/label"
    printf '%s' "$2" >"$d/src"
    printf '%s' "$3" >"$d/file"
    printf '%s' "${4:-}" >"$d/args"
    [ "${5:-}" = loose ] && : >"$d/loose_errors"
    if [ -f "$here/differential-masked.txt" ] && grep -v '^#' "$here/differential-masked.txt" | awk '{print $1}' | grep -qxF "$1"; then
        grep -v '^#' "$here/differential-masked.txt" | awk -v l="$1" '$1 == l { print $2 }' >"$d/masked"
    fi
}

if [ -n "$corpus_dir" ]; then
    for f in "$corpus_dir"/*.ol; do
        add_case "$(basename "$corpus_dir")/$(basename "$f")" "$corpus_dir" "$(basename "$f")" "" loose
    done
fi

standard_corpus() {
# compat: every program but the ones run with `olang test`
for f in "$root"/tests/compat/programs/*.ol; do
    head -5 "$f" | grep -q '^// compat: test' && continue
    one="$work/compat/$(basename "$f" .ol)"
    mkdir -p "$one"
    cp "$f" "$one/"
    add_case "compat/$(basename "$f")" "$one" "$(basename "$f")"
done
for d in "$root"/tests/compat/programs/*/; do
    [ -f "$d/main.ol" ] && add_case "compat/$(basename "$d")/" "${d%/}" main.ol
done

# examples: what examples/run_all.ol runs. Its skips and arguments are
# repeated here; keep the two lists the same.
example_skipped() {
    case "$1" in
        web/webserver/|web/app/|web/ledger/|data-processing/climate/|data-processing/crimes/) return 0 ;;
    esac
    return 1
}
example_args() {
    case "$1" in
        concurrency/demo/) echo "--ticks 48 --fast --quiet --seed 7" ;;
    esac
}
ex="$root/examples"
for f in "$ex"/*.ol; do
    [ "$(basename "$f")" = run_all.ol ] && continue
    one="$work/examples/$(basename "$f" .ol)"
    mkdir -p "$one"
    cp "$f" "$one/"
    add_case "examples/$(basename "$f")" "$one" "$(basename "$f")"
done
discover() {
    local rel=$1 depth=$2
    if [ -f "$ex/$rel/main.ol" ]; then
        example_skipped "$rel/" || add_case "examples/$rel/" "$ex/$rel" main.ol "$(example_args "$rel/")"
        return
    fi
    [ "$depth" -ge 3 ] && return
    local sub
    for sub in $(ls "$ex/$rel" | sort); do
        [ -d "$ex/$rel/$sub" ] && discover "$rel/$sub" $((depth + 1))
    done
}
for d in $(ls "$ex" | sort); do
    [ -d "$ex/$d" ] && discover "$d" 1
done

# docs: the files tests/doc_examples_test.rs reads, each runnable block
docs="$work/docs"
mkdir -p "$docs"
doc_index=0
for md in $(grep -o 'include_str!("\.\./[^"]*\.md")' "$root/tests/doc_examples_test.rs" | sed 's/.*"\.\.\/\(.*\)")/\1/'); do
    doc_index=$((doc_index + 1))
    awk -v out="$docs/$doc_index" -v name="$md" '
        /^```/ {
            if (inblock) { close(path); print name ":" start "\t" dir; inblock = 0; next }
            info = substr($0, 4); split(info, w, " ")
            if (w[1] == "olang" && info !~ /no-run/) {
                inblock = 1; start = NR + 1
                dir = out "-" start
                system("mkdir -p \"" dir "\""); path = dir "/block.ol"
                printf "" > path
            }
            next
        }
        inblock { print >> path }
    ' "$root/$md"
done >"$work/docs.list"
while IFS="$(printf '\t')" read -r label dir; do
    add_case "docs/$label" "$dir" block.ol
done <"$work/docs.list"

# olang-aot's programs whose output is the platform's (libm digits): no
# recorded .out for cargo test, so compared here with `olang run`
for f in "$here"/../tests/platform/*.ol; do
    add_case "aot-platform/$(basename "$f")" "$(cd "$here/../tests/platform" && pwd)" "$(basename "$f")" "" loose
done

# --sanitize: olang-aot's own test programs too (their folder, for the
# modules some of them use)
if [ -n "$sanitize" ]; then
    for f in "$here"/../tests/programs/*.ol; do
        add_case "aot/$(basename "$f")" "$(cd "$here/../tests/programs" && pwd)" "$(basename "$f")" "" loose
    done
fi
}
[ -z "$corpus_dir" ] && standard_corpus

if [ -n "$list_only" ]; then
    for d in "$cases"/*/; do cat "$d/label"; echo; done
    rm -rf "$work"
    exit 0
fi

echo "differential: $count cases, $jobs at a time${sanitize:+, sanitized (ASan, UBSan, leaks)}"
echo "  olang:     $OLANG"
echo "  olang-aot: $OLANG_AOT"
started=$(date +%s)
ls -d "$cases"/*/ | sed 's:/$::' | xargs -P "$jobs" -n 1 bash "$0" --one &
wait $!
elapsed=$(( $(date +%s) - started ))

# ---- report -----------------------------------------------------------------

known_file="$here/differential-known.txt"
sanitize_known_file="$here/differential-sanitize-known.txt"
listed_in() {
    [ -f "$1" ] && grep -v '^#' "$1" | awk '{print $1}' | grep -qxF "$2"
}
is_known() { listed_in "$known_file" "$1"; }

agree=0; unstable=0; known=0; new=0; fixed=""; unstable_list=""
report="$work/report"
: >"$report"
for d in "$cases"/*/; do
    d=${d%/}
    label=$(cat "$d/label")
    status=$(cat "$d/status" 2>/dev/null || echo crashed)
    case "$status" in
        agree)
            agree=$((agree + 1))
            is_known "$label" && fixed="$fixed  $label"$'\n'
            [ -n "$sanitize" ] && listed_in "$sanitize_known_file" "$label" && fixed="$fixed  $label (sanitize)"$'\n'
            ;;
        unstable)
            unstable=$((unstable + 1))
            unstable_list="$unstable_list  $label"$'\n'
            ;;
        *)
            listed=""
            if [ "$status" = sanitize ]; then
                # a finding listed for the sanitizer: its output is then
                # held to differential-known.txt like any other case's
                if listed_in "$sanitize_known_file" "$label"; then
                    status=$(cat "$d/outcome")
                    { [ "$status" = agree ] || is_known "$label"; } && listed=1
                fi
            else
                is_known "$label" && listed=1
            fi
            if [ -n "$listed" ]; then
                known=$((known + 1))
                continue
            fi
            new=$((new + 1))
            {
                echo "=== $label: $status"
                if [ "$status" = build ]; then
                    sed 's/^/    /' "$d/build.log" | head -20
                elif [ "$status" = sanitize ]; then
                    grep -v '^ *#[0-9]* 0x[0-9a-f]* in \(std::\|core::\|__\)' "$d/sanitizer.log" | sed 's/^/    /' | head -40
                else
                    a=olang1; b=native
                    if [ "$(cat "$d/compared" 2>/dev/null)" = olang1.masked ]; then
                        a=olang1.masked; b=native.masked
                        echo "--- (digits masked: olang run's own output varies in numbers)"
                    fi
                    if ! cmp -s "$d/$a.code" "$d/$b.code"; then
                        echo "--- exit status: olang $(cat "$d/$a.code"), native $(cat "$d/$b.code")"
                    fi
                    for stream in out err; do
                        if ! cmp -s "$d/$a.$stream" "$d/$b.$stream"; then
                            echo "--- std$stream (- olang run, + native)"
                            diff -u "$d/$a.$stream" "$d/$b.$stream" | tail -n +3 | head -40
                        fi
                    done
                fi
                echo
            } >>"$report"
            ;;
    esac
done

cat "$report"
if [ -n "$fixed" ]; then
    echo "listed as known but now agree (remove these lines):"
    printf '%s' "$fixed"
    echo
fi
if [ -n "$unstable_list" ]; then
    echo "unstable under olang run itself (not compared):"
    printf '%s' "$unstable_list"
    echo
fi
echo "differential: $agree agree, $new differ, $known known, $unstable unstable, $count cases, ${elapsed}s"
if [ -n "$keep" ]; then
    echo "  work folder: $work"
else
    rm -rf "$work"
fi
[ "$new" -eq 0 ]
