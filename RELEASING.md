# Releasing olang

A release is one commit on `main` and its tag. `tools/release.sh` makes both
on your own machine and never pushes. Pushing the tag starts
`.github/workflows/release.yml`, which builds, signs and publishes.

You need `cargo`, `gh` signed in with access to `open-lang/olang`, `openssl`,
and a C compiler for the native compiler's checks. The signing key and the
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
of release may break. [docs/stability.md](docs/stability.md) has the promise
itself.

### 2. Rehearse

Be on `main` with a clean tree, then:

```bash
tools/release.sh 1.2.0 --dry-run
```

This runs every check: formatting, clippy, the test suite, the examples, the
native compiler's own gate and the compatibility programs. It then makes the
version bump, shows it, and puts the tree back.

### 3. Make the commit and the tag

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

### 4. Look at what is going out

```bash
git show --stat HEAD
git log --oneline origin/main..HEAD
```

Pushing `main` publishes every commit in that second list.

### 5. Push

```bash
git push origin main
git push origin v1.2.0
```

### 6. Watch the workflow

```bash
gh run list --repo open-lang/olang --workflow release.yml --limit 1
gh run watch RUN_ID --repo open-lang/olang
```

It publishes these files, with `SHA256SUMS`, its signature and a build
attestation for each archive and the wasm file:

| File | What is in it |
|---|---|
| `olang-VERSION-PLATFORM.tar.gz` | `olang` and `otc` for macOS and Linux |
| `olang-VERSION-windows-x64.zip` | the same for Windows, when that build succeeds |
| `olang-native-VERSION-PLATFORM.tar.gz` | the native compiler and its runtimes, for `macos-arm64` and `linux-x64` |
| `olang-playground-VERSION.wasm` | the browser runtime |

The release waits for every build except Windows. If a job fails for a
passing reason, such as a download that timed out, rerun it. The workflow can
also be started by hand with an existing tag, which rebuilds that release and
replaces its files.

The last job updates the Homebrew formula, unless the version is a release
candidate. [dist/homebrew/README.md](dist/homebrew/README.md) has the steps for
doing it by hand.

### 7. Check the published release

```bash
tools/release-check.sh v1.2.0
```

It downloads the release, checks the signature and checksums, installs it into
a temporary folder with the public installer, runs programs with it (one of
them compiled natively), and upgrades from the previous release. Add `--all`
to download and checksum the files for other platforms too.

### 8. Publish the crates

Release candidates skip this step.

```bash
tools/publish-crates.sh --dry-run
tools/publish-crates.sh
```

The `olang` name on crates.io belongs to someone else, so the package there is
`olangc`. A version on crates.io can be yanked but never replaced, which is why
this comes after the check in step 7.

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
- crates.io, if step 8 was done: `cargo yank --version 1.2.0 olangc`, and the
  same for `olang-image`, `olang-ext`, `olang-ext-macros`, `olangc-ods` and
  `olangc-im`.

Fix the problem on `main` and release the next patch version. Its changelog
should say what was wrong with the version it replaces. Someone who already
installed the bad one can go back with the installer's `--version v1.1.3`.

If `tools/release-check.sh` says the signature does not verify, treat the
files as untrusted. Remove them from the GitHub release and find out how they
got there. If the signing key may have leaked, replace it as
[dist/signing/README.md](dist/signing/README.md) describes.
