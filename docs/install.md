# Installing

| option            | needs                 | command                                          |
|-------------------|-----------------------|--------------------------------------------------|
| from source       | Rust, [Bun]           | `cargo install --path . --locked`                |
| Nix               | flakes enabled        | `nix profile add github:buntec/castle`           |
| release binary    | nothing               | from [releases], with the first release          |
| Homebrew          | the tap (see below)   | `brew install buntec/tap/castle`, with the first release |

There is no release yet, so release binaries and Homebrew do not work yet.
The sections below describe them as they will be.

[releases]: https://github.com/buntec/castle/releases
[Bun]: https://bun.sh

Every option includes the web UI (`castle serve`): it is embedded in the binary.

`castle replicate HOST:PATH` needs castle on that host too
([Commands](commands.md#to-another-machine)). Once there is a release, a
static Linux binary is the easiest way to get it there.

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

The binaries are not notarized. Downloaded with a browser, macOS quarantines
them: `xattr -d com.apple.quarantine castle` lets it run. `curl` and Homebrew
do not quarantine.

## Homebrew

Each release will have a `castle.rb` formula for its binaries (macOS and Linux).
It lives in a tap, the repository `buntec/homebrew-tap` (empty until the
first release):

```sh
brew install buntec/tap/castle
```

- If Homebrew refuses an untrusted tap: `brew trust buntec/tap`.
- The formula's caveats list the optional tools to `brew install`.

Setting up the tap (maintainer, once):

1. Create the GitHub repository `buntec/homebrew-tap`.
2. Copy `castle.rb` from a release into it as `Formula/castle.rb`.
3. Optional: add a `HOMEBREW_TAP_TOKEN` secret to castle (a fine-grained
   token that can write to the tap). The release workflow then updates the
   formula itself. The `HOMEBREW_TAP` variable overrides the tap repository.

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
   It then updates the tap, if it has a token.

- A tag with a `-` (`v0.2.0-rc.1`, with that version in `Cargo.toml`) makes
  a pre-release and leaves the tap alone.
- If only the tap update fails, re-run its job: the release stays.

Pull requests that change the release workflow or the packaging run the same
builds without publishing. `scripts/release-build.sh <target>` builds one
archive locally into `dist/`.
