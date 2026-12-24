# Release signing

Every release carries a `SHA256SUMS` file listing a checksum, a
fingerprint, for each download. A checksum only proves a file arrived
intact; it cannot prove who made it, because `SHA256SUMS` sits on the
same server as the files it describes. So the publish workflow also
signs `SHA256SUMS` with a private key that lives only in a GitHub
secret, and the installers check that signature against the public key
written into `install.sh` and `install.ps1`, and `otc update` checks it
against the same key built into `otc`. Someone who could swap the
files on the release page still could not produce a signature that
matches.

The key is an ECDSA P-256 key, because `openssl` on every Mac (LibreSSL)
and every Linux can check one, and Windows can check it with .NET. No
extra tool is needed on the user's side.

Releases are signed from v1.0.0 on. The public key is
`dist/signing/olang-release.pub`.

## How the key was set up

This was done once, before v1.0.0 was tagged. The steps are kept here
for a key rotation. On your own computer, outside the repository:

```bash
# 1. the key pair
openssl ecparam -name prime256v1 -genkey -noout -out olang-release.key
openssl ec -in olang-release.key -pubout -out olang-release.pub

# 2. the private half becomes a repository secret
gh secret set OLANG_SIGNING_KEY --repo open-lang/olang < olang-release.key
```

Keep `olang-release.key` somewhere safe and offline (a password manager
is fine), then delete the copy on disk. Anyone holding it can sign
releases.

Then, in one commit, before the first signed release was tagged:

1. Copy `olang-release.pub` to `dist/signing/olang-release.pub`.
2. Paste its contents into `install.sh` as `SIGNING_KEY` (the whole PEM,
   `-----BEGIN PUBLIC KEY-----` through `-----END PUBLIC KEY-----`,
   inside the double quotes), into `install.ps1` as `$SigningKey`, and
   into `otc/src/commands/releases.rs` as `RELEASE_SIGNING_KEY`, so `otc
   update` checks the same signature.
3. Set `SIGNED_FROM` in `install.sh`, `$SignedFrom` in `install.ps1` and
   `SIGNED_FROM` in `otc/src/commands/releases.rs` to the tag of that
   first signed release, `v1.0.0`.
   Releases older than it install with a note that only their checksum
   was checked; releases from it on must carry a good signature.

`tests/apps/install_script_test.rs` checks that the four copies of the
key agree. The publish workflow refuses to publish when `install.sh`
carries a key but the secret is missing, or when the signature it made
does not verify against `install.sh`'s key.

## What each release carries

- `SHA256SUMS`, the checksums of every download;
- `SHA256SUMS.sig`, a DER-encoded ECDSA signature of it;
- a GitHub build provenance attestation for each download built on
  GitHub, which records the workflow run it came from. The macOS packages
  of 1.2.0 and later are built on a Mac and have none (1.2.0's native
  compiler has one).

To check a download by hand, put it, `SHA256SUMS`, `SHA256SUMS.sig`
and `olang-release.pub` in one folder and run:

```bash
openssl dgst -sha256 -verify olang-release.pub -signature SHA256SUMS.sig SHA256SUMS
shasum -a 256 -c SHA256SUMS --ignore-missing
gh attestation verify olang-1.0.0-macos-arm64.tar.gz --owner ooyeku
```

Releases up to 1.1.3 were attested before the repository moved to
`open-lang/olang`, so they need `--owner ooyeku`. For a later release, use
`--repo open-lang/olang`.

## Rotating the key

Make a new pair as above, replace the secret, the public key file,
both installers' copies and otc's in one commit, and set `SIGNED_FROM` to the next
release. Older releases signed with the old key then fail the check,
so any release people still install by version has to be signed again:
make it a draft, run the release workflow for its tag if that run's files
have expired, and run the publish workflow.

## macOS notarisation (optional)

The macOS downloads are ad-hoc signed. That is enough for the installer,
because `curl` does not mark files as coming from the internet, but a
tarball downloaded with a browser is quarantined, and Gatekeeper refuses
to open the programs until the user clears the mark. Notarised programs
open normally.

Notarisation needs a paid Apple Developer account, and olang's releases
don't have it. With one, sign `olang` and `otc` with the Developer ID and the
hardened runtime (`dist/macos/entitlements.plist` allows the JIT) and submit
them with `xcrun notarytool` before `tools/release-mac.sh` packs them.
