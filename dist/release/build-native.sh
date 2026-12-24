#!/bin/sh
# Builds the native compiler's release tarball: what `otc toolchain native`
# installs, and `olang build --native` needs beside a C compiler.
# tools/release-mac.sh runs it on a Mac, and the release workflow
# (.github/workflows/release.yml) on Linux, in the manylinux container the
# olang binary is built in (build-linux.sh).
#
#   dist/release/build-native.sh VERSION NAME     (NAME: macos-arm64, linux-x64)
#
# The tarball holds one folder:
#
#   olang-aot                         the compiler
#   libolang_aot_runtime.a            the runtime boxed programs link
#   libolang_aot_runtime_lean.a       the same without windows and games
#   libolang_aot_runtime*.link        the system libraries each one needs
#   native.json                       what they were made for, with checksums
#
# Run from the repository root. Leaves olang-native-VERSION-NAME.tar.gz there.
set -eu

VERSION=$1
NAME=$2
STAGE="olang-native-$VERSION-$NAME"
OUT="${CARGO_TARGET_DIR:-target}/release"
case "$OUT" in /*) ;; *) OUT="$PWD/$OUT" ;; esac

if ! command -v cargo >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
        sh -s -- -y --profile minimal --default-toolchain stable
    PATH="$HOME/.cargo/bin:$PATH"
fi
rustc --version

# olang embeds the browser runtimes from the target folder; nothing here
# uses them
OLANG_WASM="${TMPDIR:-/tmp}/no-browser-runtime.wasm"
OLANG_WASM_FULL=$OLANG_WASM
: >"$OLANG_WASM"
export OLANG_WASM OLANG_WASM_FULL

rm -rf "$STAGE"
mkdir "$STAGE"

# Each on its own: built together they would share their features.
cargo build --release --locked -p olang-aot
cp "$OUT/olang-aot" "$STAGE/"
strip "$STAGE/olang-aot"

# runtime NAME CARGO-ARGUMENT...: one runtime, with the libraries rustc says
# it needs. Built without debug information, which would be nine tenths of
# it and which no program uses. (Not taken out afterwards: Apple's `strip -S`
# breaks the assembled objects of the TLS library.)
runtime() {
    file=$1
    shift
    log="$OUT/native-static-libs.txt"
    CARGO_PROFILE_RELEASE_DEBUG=false cargo rustc --release --locked -p olang-aot-runtime --crate-type staticlib "$@" \
        -- --print "native-static-libs=$log"
    cp "$OUT/libolang_aot_runtime.a" "$STAGE/$file.a"
    cp "$log" "$STAGE/$file.link"
    [ -s "$STAGE/$file.link" ] || { echo "rustc named no libraries for $file" >&2; exit 1; }
}
runtime libolang_aot_runtime_lean --no-default-features
case "$NAME" in
    # as the olang binary of a Linux release: no gamepad or audio
    linux-*) runtime libolang_aot_runtime --no-default-features --features olang/gui,olang/toad ;;
    *) runtime libolang_aot_runtime ;;
esac

sum() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
{
    printf '{\n  "format": 1,\n  "olang": "%s",\n  "target": "%s",\n  "files": {' "$VERSION" "$NAME"
    comma=""
    for path in "$STAGE"/olang-aot "$STAGE"/lib*; do
        printf '%s\n    "%s": { "size": %s, "sha256": "%s" }' \
            "$comma" "${path##*/}" "$(wc -c <"$path" | tr -d ' ')" "$(sum "$path")"
        comma=","
    done
    printf '\n  }\n}\n'
} >native.json.new
mv native.json.new "$STAGE/native.json"

# Check it before shipping it: the version, and a program of each kind
# (typed, boxed, and one that links the whole runtime).
said=$("./$STAGE/olang-aot" --version)
[ "$said" = "olang-aot $VERSION" ] || { echo "the compiler says '$said', not $VERSION" >&2; exit 1; }
try=$(mktemp -d)
echo 'println(1 + 2)' >"$try/typed.ol"
echo 'println(unwrap(json.parse("[1, 2]")))' >"$try/boxed.ol"
echo 'println(typeof(gui.available()))' >"$try/whole.ol"
check() {
    OLANG_AOT_CACHE=0 "./$STAGE/olang-aot" build "$try/$1.ol" -o "$try/$1"
    got=$("$try/$1")
    [ "$got" = "$2" ] || { echo "the $1 program printed '$got', not '$2'" >&2; exit 1; }
    echo "$1: $got"
}
check typed 3
check boxed '[1, 2]'
check whole Bool
rm -rf "$try"

tar -czf "$STAGE.tar.gz" "$STAGE"
ls -l "$STAGE.tar.gz"
