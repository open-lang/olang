# The Homebrew tap

`brew install olang` via a personal tap. No new accounts, no central
approval — a tap is just a GitHub repo with a magic name, and the
existing `ooyeku` account is all it takes.

## One-time setup

1. Create a **public** GitHub repo named exactly `homebrew-olang`
   (i.e. `ooyeku/homebrew-olang`). The `homebrew-` prefix is what lets
   `brew tap ooyeku/olang` find it.
2. Render `olang.rb.tmpl` from this directory into `Formula/olang.rb`
   in that repo. (The repo needs nothing else — no README required, though one
   is polite.)
3. Fill in the real `version` and the four `sha256` values (below),
   commit, push.

Users then install with:

```bash
brew install ooyeku/olang/olang     # installs both `olang` and `otc`
```

Use the full name: Homebrew 6 and later refuses to load a formula from a
tap it has not been told to trust, and `brew install <tap>/<formula>` is
what records that trust, for that formula (`brew tap ooyeku/olang &&
brew install olang` stops with "Refusing to load formula ... from
untrusted tap" until `brew trust --formula ooyeku/olang/olang`, or
`brew trust ooyeku/olang` for the whole tap).

## Per-release update

After a release is published:

1. Write the new formula. It is `olang.rb.tmpl` with the version and the four
   checksums from the release's `SHA256SUMS`:

   ```bash
   tools/release-mac.sh homebrew 1.2.0
   ```

2. Copy the file it names over the tap's `Formula/olang.rb`.
3. Sanity-check locally, then commit and push the tap:

   ```bash
   brew reinstall --build-from-source ooyeku/olang/olang   # uses the local formula
   brew test olang                                          # runs the formula's test block
   ```

Users pick the new version up with a plain `brew upgrade olang`.

## Keeping the copies in sync

`olang.rb.tmpl` in this directory is the template of record — if the
asset naming or install layout in the release workflow ever changes,
change this file in the same commit, then propagate to the tap at the
next release.
