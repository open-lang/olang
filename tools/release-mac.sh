#!/usr/bin/env bash
# release-mac.sh: the part of a release that is made on a Mac.
#
#   tools/release-mac.sh build VERSION              build and check the three macOS packages
#   tools/release-mac.sh publish VERSION NOTES.md   upload them to a draft release and start
#                                                   publish.yml, which signs and publishes
#   tools/release-mac.sh homebrew VERSION           write the tap's formula for the release
#
# Run it on an Apple silicon Mac after the tag is pushed. The tag starts
# release.yml, which builds everything else; `build` waits for that run's
# browser runtime, and `publish` for the whole run. RELEASING.md has the
# steps in order.
#
# Rust writes the paths of the source and of the crates into a program, so
# everything is built under one plainly named folder, with its own cargo
# home, and `build` refuses a package that carries any other path of this
# computer.
#
#   OLANG_RELEASE_DIR   the folder (default /private/tmp/olang-release)
#   SDKROOT             the macOS SDK (default: xcrun's)
#   OLANG_RELEASE_REFUSE  more words no package may contain, separated by
#                       spaces, in any case
set -euo pipefail

REPO=open-lang/olang
DIR=${OLANG_RELEASE_DIR:-/private/tmp/olang-release}
usage() { sed -n '4,8p' "$0" | sed 's/^# *//'; exit 2; }
die() { echo "release-mac: $*" >&2; exit 1; }
step() { printf '\n== %s\n' "$*"; }

[ $# -ge 2 ] || usage
COMMAND=$1
VERSION=${2#v}
TAG=v$VERSION
case "$VERSION" in
    *[!A-Za-z0-9.-]*) die "'$VERSION' is not a version" ;;
    [0-9]*.[0-9]*.[0-9]*) ;;
    *) die "'$VERSION' is not a version like 1.2.0" ;;
esac
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=$DIR/$VERSION
SRC=$WORK/src
OUT=$WORK/packages

# the newest release.yml run of the tag
release_run() {
    local commit
    commit=$(gh api "repos/$REPO/commits/$TAG" -q .sha)
    gh run list --repo "$REPO" --workflow release.yml --commit "$commit" --limit 1 \
        --json databaseId -q '.[0].databaseId'
}

# check_paths FILE: nothing from this computer but the build folder. A
# temporary path with a folder in it, or any path to a crate's source or its
# build output, is a place something was built (the browser runtime was
# built by GitHub's runner); a home path without those is an example in
# olang's help.
check_paths() {
    local found word
    found=$(strings -a "$1" | grep -E -o '/[A-Za-z0-9._/-]+' |
        grep -E '^(/private/tmp|/private/var|/var/folders)/[^/]+/|^/.+/(registry/src|release/build)/' |
        grep -v -F "$WORK/" | grep -v '^/home/runner/' | sort -u | head -5 || true)
    [ -z "$found" ] || die "$1 carries paths of this computer:
$found"
    for word in "$(id -un)" "$HOME" ${OLANG_RELEASE_REFUSE:-}; do
        found=$(strings -a "$1" | grep -c -i -F -- "$word" || true)
        [ "$found" = 0 ] || die "$1 contains '$word'"
    done
}

# check_macos FILE ARCH: nothing it needs to start is newer than macOS
# $OLDEST_MACOS. Names every function, constant and class the file takes from
# the system in a source file, but for those linked weakly, and has clang
# compare them with the SDK's headers. A name in no header read here is
# refused too, as its age is not known: find its header and add it, or, for
# one Apple does not declare, add the name to UNDECLARED.
OLDEST_MACOS=11.0
UNDECLARED='CGSMainConnectionID|CGSSetWindowBackgroundBlurRadius|_.*|objc_.*'
check_macos() {
    local source=$WORK/needs.m said found header
    {
        {
            otool -L "$1" | sed -n 's|.*/\([A-Za-z]*\)\.framework/.*|\1/\1.h|p'
            for header in CoreAudio/AudioHardwareTapping.h IOKit/IOKitLib.h IOKit/hid/IOHIDManager.h \
                IOKit/hid/IOHIDLib.h IOKit/pwr_mgt/IOPMLib.h CommonCrypto/CommonCrypto.h \
                CommonCrypto/CommonRandom.h dispatch/dispatch.h libkern/OSCacheControl.h mach-o/dyld.h \
                mach/mach.h mach/mach_time.h malloc/malloc.h net/if.h objc/message.h objc/runtime.h \
                os/lock.h os/log.h sys/clonefile.h sys/event.h sys/ioctl.h sys/mman.h sys/mount.h \
                sys/random.h sys/resource.h sys/socket.h sys/stat.h sys/sysctl.h sys/time.h sys/uio.h \
                sys/wait.h sys/xattr.h copyfile.h crt_externs.h dirent.h dlfcn.h execinfo.h fcntl.h \
                iconv.h ifaddrs.h libproc.h math.h netdb.h poll.h pthread.h signal.h spawn.h stdio.h \
                stdlib.h string.h termios.h time.h unistd.h util.h; do
                echo "$header"
            done
        } | while read -r header; do
            printf '#if __has_include(<%s>)\n#include <%s>\n#endif\n' "$header" "$header"
        done
        echo 'void needs(void) {'
        nm -m -u "$1" | sed -n '/ weak external /!s/.* external _\([^ ]*\) (from .*/\1/p' | sort -u |
            sed -e 's/^OBJC_CLASS_\$_\(.*\)/(void)[\1 class];/' -e t -e '/\$/d' -e 's/.*/(void)\&&;/'
        echo '}'
    } > "$source"
    said=$(xcrun clang -target "$2-apple-macos$OLDEST_MACOS" -fsyntax-only -fobjc-arc -ferror-limit=0 \
        -Wno-everything -Wunguarded-availability "$source" 2>&1 || true)
    [ "$(grep -c '(void)' "$source")" -gt 100 ] || die "could not read what $1 needs from macOS"
    found=$(printf '%s\n' "$said" | sed -n "s/.*warning: \('.*' is only available on macOS [0-9.]*\).*/\1/p" | sort -u)
    [ -z "$found" ] || die "$1 does not start on macOS $OLDEST_MACOS:
$found"
    found=$(printf '%s\n' "$said" | sed -n 's/.*error: //p' |
        grep -v -E "^use of undeclared identifier '($UNDECLARED)'" | sort -u || true)
    [ -z "$found" ] || die "cannot tell which macOS $1 needs:
$found"
}

# package_programs NAME TARGET MACOS: olang and otc, for that macOS and later
package_programs() {
    local stage="olang-$VERSION-$1" bin
    step "olang and otc, $1"
    MACOSX_DEPLOYMENT_TARGET=$3 cargo build --release --locked --target "$2" -p olang -p otc
    rm -rf "$stage" && mkdir "$stage"
    cp "target/$2/release/olang" "target/$2/release/otc" LICENSE README.md "$stage/"
    strip "$stage/olang" "$stage/otc"
    for bin in olang otc; do
        check_paths "$stage/$bin"
        check_macos "$stage/$bin" "${2%%-*}"
        [ "$("./$stage/$bin" --version)" = "$bin $VERSION" ] || die "$stage/$bin is not $VERSION"
    done
    check_program "$PWD/$stage/olang"
    COPYFILE_DISABLE=1 tar --no-xattrs --uid 0 --gid 0 --uname '' --gname '' -czf "$OUT/$stage.tar.gz" "$stage"
}

# check_program OLANG: it runs a program, and has the browser runtimes in it
check_program() {
    cat > "$WORK/check.ol" <<'OL'
fn fib(n: Int) -> Int = if n < 2 => n else => fib(n - 1) + fib(n - 2)
println(fib(20))
println(is_ok(runtime.wasm()), is_ok(runtime.wasm("full")))
OL
    local said
    said=$(HOME=$WORK/home "$1" "$WORK/check.ol")
    [ "$said" = "6765
true true" ] || die "$1 ran the check and printed: $said"
}

build() {
    [ "$(uname -sm)" = "Darwin arm64" ] || die "build needs an Apple silicon Mac"
    arch -x86_64 /usr/bin/true 2>/dev/null || die "the Intel package is checked under Rosetta: softwareupdate --install-rosetta"
    command -v rustup >/dev/null || die "build needs rustup"
    local run toolchain
    run=$(release_run)
    [ -n "$run" ] || die "no release.yml run of $TAG: push the tag first"

    # a build that stopped part way goes on from where it was
    step "source of $TAG, in $SRC"
    if [ "$(git -C "$SRC" rev-parse HEAD 2>/dev/null)" != "$(gh api "repos/$REPO/commits/$TAG" -q .sha)" ] ||
        ! git -C "$SRC" diff --quiet HEAD; then
        rm -rf "$WORK"
        mkdir -p "$WORK"
        git clone -q --depth 1 --branch "$TAG" "https://github.com/$REPO.git" "$SRC"
    fi
    rm -rf "$OUT" && mkdir -p "$OUT" "$WORK/home"
    # a toolchain of its own: one with rust-src writes its own folder's
    # path into the programs
    toolchain=stable
    export RUSTUP_HOME="$DIR/rustup"
    rustup toolchain install "$toolchain" --profile minimal --no-self-update \
        --target aarch64-apple-darwin --target x86_64-apple-darwin
    PATH="$(dirname "$(rustup which --toolchain "$toolchain" cargo)"):$PATH"
    export PATH CARGO_HOME="$WORK/cargo" SDKROOT="${SDKROOT:-$(xcrun --show-sdk-path)}"
    unset CARGO_TARGET_DIR RUSTFLAGS OLANG_WASM OLANG_WASM_FULL
    rustc --version

    step "the browser runtimes, from run $run"
    mkdir -p "$SRC/target"
    rm -rf "$SRC/target/wasm-full" "$SRC/target/wasm32-unknown-unknown"
    until gh run download "$run" --repo "$REPO" --name runtime-wasm --dir "$SRC/target" 2>/dev/null; do
        [ "$(gh run view "$run" --repo "$REPO" --json status -q .status)" != completed ] ||
            die "run $run ended without a browser runtime"
        echo "not built yet; looking again in a minute"
        sleep 60
    done

    cd "$SRC"
    # The oldest macOS each one is built for: Rust's own defaults, said here so
    # that the C libraries are built for them too. Left out, those are built
    # for this Mac's version, and linking a native program warns about it.
    package_programs macos-arm64 aarch64-apple-darwin 11.0
    package_programs macos-x64 x86_64-apple-darwin 10.12
    step "the native compiler, macos-arm64"
    MACOSX_DEPLOYMENT_TARGET=11.0 dist/release/build-native.sh "$VERSION" macos-arm64
    check_paths "olang-native-$VERSION-macos-arm64/olang-aot"
    check_macos "olang-native-$VERSION-macos-arm64/olang-aot" arm64
    mv "olang-native-$VERSION-macos-arm64.tar.gz" "$OUT/"
    step "built"
    (cd "$OUT" && shasum -a 256 -- *.tar.gz)
}

publish() {
    local notes=${3:-} run arm64 x64 native state kind=()
    [ -s "$notes" ] || die "publish needs the release notes: tools/release-mac.sh publish $VERSION NOTES.md"
    sum() { [ -s "$OUT/$1" ] || die "no $OUT/$1: run build first"; shasum -a 256 "$OUT/$1" | cut -d' ' -f1; }
    arm64=$(sum "olang-$VERSION-macos-arm64.tar.gz")
    x64=$(sum "olang-$VERSION-macos-x64.tar.gz")
    native=$(sum "olang-native-$VERSION-macos-arm64.tar.gz")
    run=$(release_run)
    [ -n "$run" ] || die "no release.yml run of $TAG"
    step "waiting for GitHub's builds, run $run"
    gh run watch "$run" --repo "$REPO" --interval 60 --exit-status >/dev/null ||
        die "run $run did not succeed: gh run view $run --repo $REPO"

    state=$(gh release view "$TAG" --repo "$REPO" --json isDraft -q .isDraft 2>/dev/null || echo none)
    case "$state" in
        false) die "$TAG is already published" ;;
        none)
            step "a draft release of $TAG"
            case "$VERSION" in *-*) kind=(--prerelease) ;; esac
            gh release create "$TAG" --repo "$REPO" --draft --verify-tag --title "$TAG" \
                --notes-file "$notes" ${kind[@]+"${kind[@]}"}
            ;;
    esac
    gh release upload "$TAG" --repo "$REPO" --clobber "$OUT"/*.tar.gz
    gh workflow run publish.yml --repo "$REPO" -f tag="$TAG" -f run_id="$run" \
        -f macos_arm64_sha256="$arm64" -f macos_x64_sha256="$x64" -f macos_native_sha256="$native"
    echo "publish.yml is signing and publishing it:"
    echo "  gh run list --repo $REPO --workflow publish.yml --limit 1"
}

homebrew() {
    local sums formula=$WORK/olang.rb
    mkdir -p "$WORK"
    sums=$(curl -fsSL "https://github.com/$REPO/releases/download/$TAG/SHA256SUMS")
    sha() { printf '%s\n' "$sums" | awk -v f="olang-$VERSION-$1.tar.gz" '$2 == f { print $1 }'; }
    sed -e "s/@VERSION@/$VERSION/g" \
        -e "s/@SHA_MACOS_ARM64@/$(sha macos-arm64)/" -e "s/@SHA_MACOS_X64@/$(sha macos-x64)/" \
        -e "s/@SHA_LINUX_X64@/$(sha linux-x64)/" -e "s/@SHA_LINUX_ARM64@/$(sha linux-arm64)/" \
        "$ROOT/dist/homebrew/olang.rb.tmpl" > "$formula"
    ! grep -q '@[A-Z_0-9]*@' "$formula" || die "$formula still has placeholders"
    [ "$(grep -c -E 'sha256 "[0-9a-f]{64}"' "$formula")" = 4 ] || die "$formula does not have four checksums"
    ruby -c "$formula" >/dev/null
    echo "$formula"
}

case "$COMMAND" in
    build) build ;;
    publish) publish "$@" ;;
    homebrew) homebrew ;;
    *) usage ;;
esac
