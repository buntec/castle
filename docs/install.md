# Installing

| option            | needs                 | command                                          |
|-------------------|-----------------------|--------------------------------------------------|
| release binary    | nothing               | download from [releases], see below              |
| Homebrew          | the tap (see below)   | `brew install buntec/tap/castle`                 |
| Nix               | flakes enabled        | `nix profile add github:buntec/castle`           |
| from source       | Rust, [Bun], checkout | `cargo install --path . --locked`                |

[releases]: https://github.com/buntec/castle/releases
[Bun]: https://bun.sh

Every option includes the web UI (`castle serve`): it is embedded in the binary.

`castle replicate HOST:PATH` needs castle on that host too
([Commands](commands.md#to-another-machine)); a static Linux binary is the easiest
way to get it there.

## Release binaries

| platform            | archive                                        |
|---------------------|------------------------------------------------|
| macOS, Apple silicon | `castle-<version>-aarch64-apple-darwin.tar.gz` |
| macOS, Intel        | `castle-<version>-x86_64-apple-darwin.tar.gz`  |
| Linux, x86_64       | `castle-<version>-x86_64-unknown-linux-musl.tar.gz` |
| Linux, arm64        | `castle-<version>-aarch64-unknown-linux-musl.tar.gz` |

- Linux binaries are static (musl): they run on any distribution.
- Each archive has a `.sha256` file; `SHA256SUMS` lists them all.

```sh
v=0.1.0 t=aarch64-apple-darwin
curl -fLO https://github.com/buntec/castle/releases/download/v$v/castle-$v-$t.tar.gz
curl -fLO https://github.com/buntec/castle/releases/download/v$v/castle-$v-$t.tar.gz.sha256
shasum -a 256 -c castle-$v-$t.tar.gz.sha256     # Linux: sha256sum -c
tar xzf castle-$v-$t.tar.gz
mkdir -p ~/.local/bin && install castle-$v-$t/castle ~/.local/bin/
```

macOS binaries are signed with a Developer ID and notarized by Apple, once
the maintainer has set up [signing](#signing-and-notarizing-macos-binaries);
v0.1.0 is not.

- Downloaded with a browser, macOS quarantines the archive and what it
  unpacks. A notarized `castle` runs anyway; macOS checks with Apple online
  on the first run, since a bare binary cannot carry its ticket ("stapling").
- Offline on that first run, or with an unsigned release:
  `xattr -d com.apple.quarantine castle` lets it run.
- `curl` and Homebrew do not quarantine.
- Check a binary: `spctl -a -vv -t install castle` says
  `source=Notarized Developer ID`.

## Homebrew

Each release has a `castle.rb` formula for its binaries (macOS and Linux).
It lives in a tap, the repository `buntec/homebrew-tap`:

```sh
brew install buntec/tap/castle
```

- If Homebrew refuses an untrusted tap: `brew trust buntec/tap`.
- The formula's caveats list the optional tools to `brew install`.

How the tap stays current:

- Each release's workflow renders `castle.rb` for it and commits it to the tap
  as `Formula/castle.rb`, with the `HOMEBREW_TAP_TOKEN` secret (a fine-grained
  token that can write to the tap). Pre-releases leave the tap alone.
- The `HOMEBREW_TAP` variable overrides the tap repository. Without the token,
  copy `castle.rb` from the release into the tap by hand.

The template is [`packaging/homebrew/castle.rb`](../packaging/homebrew/castle.rb);
`packaging/homebrew/render.sh <version> SHA256SUMS` fills it in.

## Nix

```sh
nix run github:buntec/castle -- --help     # run without installing
nix profile add github:buntec/castle       # install (older Nix: profile install)
nix develop                                # dev shell, in a checkout
```

- The dev shell has Rust, Bun, `just` and all the optional tools below.
- The package links nixpkgs' SQLite (nixpkgs policy); the other builds use
  the SQLite bundled with rusqlite.
- `nix build` runs the installed binary against a temporary store.
- The web UI's npm packages are a fixed-output derivation. After
  `frontend/bun.lock` changes, update `outputHash` in
  [`nix/package.nix`](../nix/package.nix): build, and copy the hash that
  `nix build` reports. The Nix CI workflow fails until then.

## From source

Needs Rust (stable) and Bun: `build.rs` builds the web UI with it.

```sh
git clone https://github.com/buntec/castle && cd castle
cargo install --path . --locked     # or: just install
```

## Optional tools

Used when on `PATH`. Run `castle reindex` after installing one (`--ocr` for OCR).

| tool                     | for                                 |
|--------------------------|-------------------------------------|
| `pdftotext` (poppler)    | text of PDFs                        |
| `djvutxt` (djvulibre)    | text of DjVu files                  |
| `ffprobe` (ffmpeg)       | capture time, GPS, camera of videos |
| `ffmpeg` (8.1+ for HEIC) | previews of videos and HEIC; similar HEIC |
| poppler + `tesseract`    | OCR of scanned PDFs (`--ocr`)       |

```sh
brew install poppler djvulibre ffmpeg tesseract                       # macOS
sudo apt install poppler-utils djvulibre-bin ffmpeg tesseract-ocr     # Debian, Ubuntu
```

## Making a release

1. Bump `version` in `Cargo.toml` (and `Cargo.lock`: `cargo check`), merge.
2. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
3. [`release.yml`](../.github/workflows/release.yml) checks the tag matches
   `Cargo.toml`, builds the four archives with
   [`scripts/release-build.sh`](../scripts/release-build.sh), checks each
   binary with [`scripts/release-smoke.sh`](../scripts/release-smoke.sh)
   (static or system-only linkage; a run against a temporary store), and
   publishes them with `SHA256SUMS` and `castle.rb` as a GitHub release.
   It then updates the tap's formula.
   With the signing secrets set, the macOS binaries are signed and notarized
   before they are archived, so the checksums and the formula are of the
   signed binaries.

- A tag with a `-` (`v0.2.0-rc.1`, with that version in `Cargo.toml`) makes
  a pre-release and leaves the tap alone.
- If only the tap update fails, re-run its job: the release stays.

Pull requests that change the release workflow or the packaging run the same
builds without publishing. `scripts/release-build.sh <target>` builds one
archive locally into `dist/`.

## Signing and notarizing macOS binaries

[`scripts/macos-sign.sh`](../scripts/macos-sign.sh) runs in the macOS builds:

- It imports the certificate into a temporary keychain (deleted afterwards),
  signs `castle` with the hardened runtime and a secure timestamp, and
  submits it to Apple's notary service with `xcrun notarytool`. A rejected
  submission fails the build and prints Apple's log.
- The smoke test then checks the signature (`codesign --verify --strict`),
  the Developer ID, the timestamp and Apple's notarization ticket.
- Without the secrets, the build logs that it left the binaries unsigned and
  releases work as before. Some but not all of them set fails the build.
- Pull requests from forks get no secrets and build unsigned; manual runs and
  pull requests from branches of this repository sign and notarize.
- Not shipped: a `.pkg` or `.dmg`, which could carry a stapled ticket. It
  would need a second (Installer) certificate, and Homebrew and `curl`
  installs never need the ticket.
- Locally, `MACOS_SIGN_IDENTITY=- scripts/release-build.sh aarch64-apple-darwin`
  signs ad hoc (no certificate, no notarization), and
  `scripts/release-smoke.sh <castle> --signed` checks that signature.

One-time setup, by the maintainer:

1. Join the [Apple Developer Program](https://developer.apple.com/programs/)
   (paid, yearly). Only its Account Holder can create the certificate.
2. Create a certificate signing request: Keychain Access, Certificate
   Assistant, *Request a Certificate From a Certificate Authority*, *Saved to
   disk*.
3. At [Certificates](https://developer.apple.com/account/resources/certificates/list),
   add a **Developer ID Application** certificate (G2 Sub-CA) from that
   request. Download it and open it, which adds it to the login keychain.
4. In Keychain Access, *My Certificates*, export
   *Developer ID Application: <name> (<team ID>)* with its private key as a
   `.p12` file, with a strong password.
5. In [App Store Connect](https://appstoreconnect.apple.com/access/integrations/api),
   *Users and Access*, *Integrations*, generate a **Team Key** with the
   **Developer** role. Download its `.p8` file (possible only once) and note
   its Key ID and the Issuer ID above the list.
6. Set the secrets, in a checkout:

   ```sh
   base64 -i developer-id.p12 | gh secret set MACOS_CERTIFICATE
   gh secret set MACOS_CERTIFICATE_PASSWORD        # prompts for the password
   gh secret set APPLE_API_KEY < AuthKey_<key ID>.p8
   gh secret set APPLE_API_KEY_ID --body '<key ID>'
   gh secret set APPLE_API_ISSUER_ID --body '<issuer ID>'
   ```

7. Delete the `.p12` and `.p8` files, or keep them somewhere safe.
8. Try it without publishing: `gh workflow run release.yml`. The macOS build
   logs say `signed and notarized castle`.

The certificate is valid for five years. Binaries signed before it expires
stay valid (the timestamp proves when); renew it and set
`MACOS_CERTIFICATE` and `MACOS_CERTIFICATE_PASSWORD` again.
