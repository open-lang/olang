# Releasing olang

A release is one commit on `main` and its tag. `tools/release.sh` makes both
on your own machine and never pushes. Pushing the tag starts
`.github/workflows/release.yml`, which builds the Linux and Windows packages.
`tools/release-mac.sh` builds the macOS ones on your Mac and has GitHub sign
and publish the release.

You need an Apple silicon Mac with Rosetta, `rustup`, `gh` signed in with
access to `open-lang/olang`, `openssl`, and a C compiler for the native
compiler's checks. The signing key and the
repository secrets are covered in
[dist/signing/README.md](dist/signing/README.md).

## Steps

### 1. Write the changelog

Everything the release changes goes under `## [Unreleased]` in `CHANGELOG.md`.
The script turns that section into the new version's, with today's date and
its compare link.

A change that breaks the 1.x promise also needs an entry in
`tests/compat/allow.toml` for this version, and the changelog has to mention
that entry's `issue`. The comments at the top of the file say what each kind
of release may break.

### 2. Rehearse

Be on `main` with a clean tree, then:

```bash
tools/release.sh 1.2.0 --dry-run
```

This runs every check: formatting, clippy, the test suite, the examples, the
native compiler's own gate with its memory checks, and the compatibility
programs. It then makes the version bump, shows it, and puts the tree back.

Run `rustup update stable` first. GitHub builds with the newest stable Rust,
and its clippy reports things an older one does not.

### 3. Pass CI

A Mac can't build or test the Linux and Windows packages, so GitHub does it
before there is a tag:

```bash
git push origin main
gh workflow run ci.yml --repo open-lang/olang --ref main
```

That lints and tests on Linux, builds for Windows and builds every Linux
package the way the release will. The next step refuses to run until it has
passed on the same commit.

### 4. Make the commit and the tag

```bash
tools/release.sh 1.2.0 -m "one line on what it is"
```

The same checks run again. The script bumps the version everywhere it is
written, saves the stdlib surface of a new minor version in
`tests/compat/surface/`, commits, and tags `v1.2.0`. Nothing has left your
machine yet. To undo it:

```bash
git tag -d v1.2.0 && git reset --hard HEAD~1
```

### 5. Look at what is going out

```bash
git show --stat HEAD
git log --oneline origin/main..HEAD
```

Pushing `main` publishes every commit in that second list.

### 6. Push

```bash
git push origin main
git push origin v1.2.0
```

### 7. Build the macOS packages

GitHub builds the Linux and Windows packages and the browser runtime. The
macOS packages are built on your Mac, from a fresh clone of the tag:

```bash
tools/release-mac.sh build 1.2.0
```

It waits for the browser runtime from GitHub's run, builds `olang` and `otc`
for Apple silicon and Intel and the native compiler for Apple silicon, and
checks each one. The Intel programs run under Rosetta for that. Everything is
in `/private/tmp/olang-release/1.2.0`, and the finished packages are in its
`packages` folder. Rust writes the build folder's path into a program, so the
script keeps to that folder and refuses a package that has another temporary
path, your home folder or your user name in it. Words in
`OLANG_RELEASE_REFUSE` are refused too.

### 8. Sign and publish

Write the release notes in a file, then:

```bash
tools/release-mac.sh publish 1.2.0 NOTES.md
```

It waits for GitHub's builds to finish, puts the macOS packages in a draft
release and starts `.github/workflows/publish.yml` with their checksums. That
workflow adds the files GitHub built, signs `SHA256SUMS` and publishes the
release:

| File | What is in it |
|---|---|
| `olang-VERSION-PLATFORM.tar.gz` | `olang` and `otc` for macOS and Linux |
| `olang-VERSION-windows-x64.zip` | the same for Windows, when that build succeeds |
| `olang-native-VERSION-PLATFORM.tar.gz` | the native compiler and its runtimes, for `macos-arm64` and `linux-x64` |
| `olang-playground-VERSION.wasm` | the browser runtime |

The files built on GitHub also get a build attestation. If a GitHub build
fails for a passing reason, such as a download that timed out, rerun it and
run `publish` again.

### 9. Check the published release

```bash
tools/release-check.sh v1.2.0
```

It downloads the release, checks the signature and checksums, installs it into
a temporary folder with the public installer, runs programs with it (one of
them compiled natively), and upgrades from the previous release. Add `--all`
to download and checksum the files for other platforms too.

### 10. Update Homebrew

Release candidates skip this step.

```bash
tools/release-mac.sh homebrew 1.2.0
```

It prints the path of the new formula. Copy it over `Formula/olang.rb` in a
clone of `ooyeku/homebrew-olang`, commit and push.

### 11. Publish the crates

Release candidates skip this step too.

```bash
tools/publish-crates.sh --dry-run
tools/publish-crates.sh
```

The `olang` name on crates.io belongs to someone else, so the package there is
`olangc`. A version on crates.io can be yanked but never replaced, which is why
this comes after the check in step 9.

## Release candidates

A version with a suffix, such as `1.2.0-rc.1`, is published as a GitHub
prerelease. The installers and Homebrew stay on the last full release. A
candidate can go out unsigned with `--allow-unsigned`; a full release can't.

## Rolling back a bad release

Never move or reuse a tag. People may already have the files, and the
checksums they recorded would stop matching.

First stop new installs. The installers take GitHub's latest full release, so
marking the bad one as a prerelease sends them back to the one before:

```bash
gh release edit v1.2.0 --repo open-lang/olang --prerelease
```

Then undo the other two channels:

- Homebrew: revert the last commit in `ooyeku/homebrew-olang`.
- crates.io, if step 11 was done: `cargo yank --version 1.2.0 olangc`, and the
  same for `olang-image`, `olang-ext`, `olang-ext-macros`, `olangc-ods` and
  `olangc-im`.

Fix the problem on `main` and release the next patch version. Its changelog
should say what was wrong with the version it replaces. Someone who already
installed the bad one can go back with the installer's `--version v1.1.3`.

If `tools/release-check.sh` says the signature does not verify, treat the
files as untrusted. Remove them from the GitHub release and find out how they
got there. If the signing key may have leaked, replace it as
[dist/signing/README.md](dist/signing/README.md) describes.
