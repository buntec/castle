# Installing

| Method | Requirements | Command |
|--------|--------------|---------|
| Release binary | None | Download from [GitHub Releases][releases] |
| Homebrew | Tap below | `brew install buntec/tap/castle` |
| Nix | Flakes enabled | `nix profile add github:buntec/castle` |
| From source | Rust, [Bun], git checkout | `cargo install --path . --locked` |

[releases]: https://github.com/buntec/castle/releases
[Bun]: https://bun.sh

Every option includes the web UI (`castle serve`), embedded in the binary.

`castle replicate HOST:PATH` requires `castle` on the remote host too (see
[Replicating over SSH](commands.md#to-another-machine)); a static Linux binary
is usually the easiest way to put it there.

## Release binaries

| Platform | Archive |
|----------|---------|
| macOS (Apple silicon) | `castle-<version>-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `castle-<version>-x86_64-apple-darwin.tar.gz` |
| Linux (x86_64) | `castle-<version>-x86_64-unknown-linux-musl.tar.gz` |
| Linux (arm64) | `castle-<version>-aarch64-unknown-linux-musl.tar.gz` |

- Linux binaries are static (musl) and run on any distribution.
- Each archive has a `.sha256` file; `SHA256SUMS` lists all archives.

```sh
v=0.16.0 t=aarch64-apple-darwin
curl -fLO https://github.com/buntec/castle/releases/download/v$v/castle-$v-$t.tar.gz
curl -fLO https://github.com/buntec/castle/releases/download/v$v/castle-$v-$t.tar.gz.sha256
shasum -a 256 -c castle-$v-$t.tar.gz.sha256     # Linux: sha256sum -c
tar xzf castle-$v-$t.tar.gz
mkdir -p ~/.local/bin && install castle-$v-$t/castle ~/.local/bin/
```

macOS binaries are signed with a Developer ID and notarized by Apple once
[signing](#signing-and-notarizing-macos-binaries) is configured (`v0.1.0` is
unsigned).

- Browser downloads are quarantined by macOS. A notarized `castle` binary runs
  after an online check with Apple on first launch (bare binaries cannot carry
  stapled tickets).
- If offline on first launch, or using an unsigned release, run
  `xattr -d com.apple.quarantine castle`.
- Downloads via `curl` and Homebrew are not quarantined.
- Check a binary with `spctl -a -vv -t install castle` (expects
  `source=Notarized Developer ID`).

## Homebrew

Each release ships a `castle.rb` formula (macOS and Linux) in the
`buntec/homebrew-tap` repository:

```sh
brew install buntec/tap/castle
```

- If Homebrew refuses an untrusted tap, run `brew trust buntec/tap`.
- Formula caveats list the optional tools to install with `brew install`.

Tap automation:

- Each release workflow renders `castle.rb` from
  [`packaging/homebrew/castle.rb`](../packaging/homebrew/castle.rb) using
  `packaging/homebrew/render.sh <version> SHA256SUMS` and commits
  `Formula/castle.rb` to the tap with the `HOMEBREW_TAP_DEPLOY_KEY` secret:
  the private half of a deploy key that has write access to the tap.
  Pre-releases leave the tap alone.
- `HOMEBREW_TAP` overrides the tap repository, which then needs a deploy key
  of its own. Without the secret, copy `castle.rb` from the release into the
  tap manually.

## Nix

```sh
nix run github:buntec/castle -- --help     # run without installing
nix profile add github:buntec/castle       # install (older Nix: profile install)
nix develop                                # dev shell in a checkout
```

- The dev shell includes Rust, Bun, `just`, and all optional tools.
- The Nix package links nixpkgs' SQLite (nixpkgs policy); other builds use
  rusqlite's bundled SQLite.
- `nix build` runs the built binary against a temporary store.
- `nix flake check` also checks the [Home Manager module](#home-manager) without
  Home Manager via [`nix/home-manager-check.nix`](../nix/home-manager-check.nix).
- The web UI's npm dependencies are a fixed-output derivation. When
  `frontend/bun.lock` changes, update `outputHash` in
  [`nix/package.nix`](../nix/package.nix) with the hash `nix build` reports (Nix
  CI fails until then).

### Home Manager

The flake exports `homeManagerModules.default` (also `homeModules.default`). It
installs Castle, writes the [config file](config.md), and points `[tools]` at
Nix store paths without adding those tools to your `PATH`:

```nix
{
  inputs.castle.url = "github:buntec/castle";
  # In your Home Manager modules:
  imports = [ inputs.castle.homeManagerModules.default ];
  programs.castle = {
    enable = true;
    settings = {                     # rendered as config.toml
      store = "~/archive/castle";
      ocr.languages = [ "deu" "eng" ];
      serve.open_browser = false;
    };
    tools.djvulibre = null;          # fall back to PATH for djvutxt
  };
}
```

| Option | Default | Sets in `[tools]` |
|--------|---------|-------------------|
| `tools.poppler` | `pkgs.poppler-utils` | `pdftotext`, `pdfinfo`, `pdftoppm` |
| `tools.djvulibre` | `pkgs.djvulibre` | `djvutxt` |
| `tools.ffmpeg` | `pkgs.ffmpeg` | `ffprobe`, `ffmpeg` |
| `tools.tesseract` | `pkgs.tesseract` (all languages) | `tesseract` |
| `tools.libarchive` | `pkgs.libarchive` | `bsdtar` |

- Setting a `tools.*` option to `null` drops it from `[tools]`; explicit paths
  in `settings.tools` win.
- `package` defaults to the flake's build (with its locked nixpkgs). Set
  `inputs.castle.inputs.nixpkgs.follows = "nixpkgs"` to build with yours, or
  `package = null` to manage only the config file.
- The config file is validated with `castle config` at build time (skipped when
  cross-compiling or when `package = null`), so unknown keys or wrong types fail
  `home-manager switch`.
- Each executable path from `tools.*` is always checked during the build, so a
  package missing the expected binary (e.g. `pkgs.poppler` instead of
  `pkgs.poppler-utils`) fails `home-manager switch`.
- The file is written under Home Manager's `xdg.configHome`, whereas Castle
  reads `$XDG_CONFIG_HOME` (falling back to `~/.config`). If you customize
  `xdg.configHome`, also set `xdg.enable = true` so `XDG_CONFIG_HOME` is
  exported.
- Home Manager owns the file read-only, and `castle config init` leaves it
  alone. Move an existing `config.toml` into `settings` first.
- Run `castle reindex` after enabling a tool (`--ocr` for OCR).

#### The web UI in the background

Setting `service.enable = true` runs `castle serve` at login, as
[`castle service install`](web-ui.md#in-the-background) does:

```nix
programs.castle.service = {
  enable = true;
  tailscale = true;                  # pass --tailscale to the service
};
```

| Option | Default | Effect |
|--------|---------|--------|
| `service.enable` | `false` | Creates the launchd agent or systemd user unit |
| `service.tailscale` | `false` | Passes `--tailscale` to the service; `false` leaves it to `settings.serve.tailscale` |
| `service.environment` | `{ }` | Extra or overridden environment variables |

- Uses the same label (`com.castle.serve`), unit (`castle-serve.service`),
  restart policy, stop timeout, log file, and sign-in link file as
  `castle service`: `castle service open`, `status`, `restart`, and `sign-out`
  work with it.
- `castle service install` and `uninstall` refuse a Home Manager service
  (detected via `CASTLE_SERVICE_MANAGER=home-manager`). Disable it with
  `service.enable = false`.
- Because the unit runs `castle` and `--config` from the Nix store,
  `home-manager switch` restarts it on upgrades or config changes (on Linux,
  with `systemd.user.startServices` enabled, the default). Each restart creates
  a new sign-in link, but signed-in browsers stay signed in (see
  [In the background](web-ui.md#in-the-background)).
- Service `PATH` is your Home Manager profile `bin` followed by system paths
  (plus `/run/wrappers/bin` first on NixOS), so `tailscale` and tools left on
  `PATH` are found.
- With `xdg.enable = true`, the service gets `XDG_CONFIG_HOME`,
  `XDG_DATA_HOME`, and `XDG_STATE_HOME` from Home Manager. If you export any of
  those yourself (e.g. in `.zshrc`), set them in `service.environment` too;
  otherwise the service keeps its sign-in link, session secret, login token,
  and default store somewhere other than where `castle service open`,
  `castle service sign-out` and other commands look. The same applies to
  `CASTLE_STORE` (which `castle service install` passes as `--store`).
- Requires a non-null `package`. macOS and Linux only.
- Before enabling it, remove any existing service installed by
  `castle service install` with `castle service uninstall`.

## From source

Needs stable Rust and Bun (`build.rs` builds the web UI with Bun):

```sh
git clone https://github.com/buntec/castle && cd castle
cargo install --path . --locked     # or: just install
```

## Optional tools

Requirements for [`castle mount`](commands.md#mount) depend on the system.

- Linux needs `fuse3` (`fusermount3`) and `/dev/fuse`. FUSE has no `[tools]`
  entry, so `castle info` does not list it.
- macOS 27 or later uses the system NFS client. No macFUSE installation or
  administrator privileges are needed. Earlier macOS versions can still
  run the other Castle commands.

Castle uses the tools below when on `PATH` or configured under `[tools]` in the
[config file](config.md). Run `castle reindex` after installing a tool (`--ocr`
for OCR). [`castle info`](commands.md#info), or *About* in the web UI, shows
which ones castle finds and where.

| Tool | Enables |
|------|---------|
| `pdftotext` (poppler) | PDF text extraction |
| `pdfinfo` (poppler) | [Document dates](metadata.md#documents) from PDF metadata |
| `djvutxt` (djvulibre) | DjVu text extraction |
| `ffprobe` (ffmpeg) | Video capture time, GPS, and camera metadata |
| `ffmpeg` (8.1+ for HEIC) | Video and HEIC previews, similar HEIC detection, HEIC OCR |
| poppler + `tesseract` | OCR for scanned PDFs and document photos (`--ocr`, `castle ocr`, web UI) and [searchable PDF export](web-ui.md#searchable-pdf-export), which needs `pdftotext`, `pdfinfo`, `pdftoppm` and Tesseract’s `pdf.ttf` |
| `bsdtar` (libarchive; macOS has it) | [Metadata of RAR comics](metadata.md#comics-cbz-cbr) (CBR) |
| `restic` (0.17+ to restore) | `castle backup`, `castle restore` (see [Backups](backups.md)) |

```sh
brew install poppler djvulibre ffmpeg tesseract                       # macOS
sudo apt install poppler-utils djvulibre-bin ffmpeg tesseract-ocr \
  libarchive-tools                                                    # Debian / Ubuntu
```

## Making a release

1. Bump `version` in `Cargo.toml` (and `Cargo.lock` via `cargo check`), then
   merge to `main`.
2. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
3. [`release.yml`](../.github/workflows/release.yml) verifies the tag matches
   `Cargo.toml`, builds the four targets with
   [`scripts/release-build.sh`](../scripts/release-build.sh), runs
   [`scripts/release-smoke.sh`](../scripts/release-smoke.sh) (linkage checks and
   a temporary-store run), and publishes the archives, `SHA256SUMS`, and
   `castle.rb` once CI and the Nix build pass on Linux and macOS (see
   [CI](development.md#ci); it may wait for a macOS runner), then updates the
   Homebrew tap. When signing secrets are set, a separate `sign` job signs and
   notarizes the macOS binaries before checksums and the formula are generated.

- A tag containing `-` (e.g. `v0.2.0-rc.1`, with the same version in
  `Cargo.toml`) creates a pre-release and leaves the tap alone.
- If only the tap update fails, re-run its job; the release stays intact.
- If macOS checks fail on a tag, nothing is published: fix on `main`, delete the
  tag (`git push --delete origin v0.2.0`), re-tag, and push.

Pull requests changing the release workflow or packaging run the same builds
without publishing. Run `scripts/release-build.sh <target>` locally to build one
archive into `dist/`.

## Signing and notarizing macOS binaries

The `sign` job runs [`scripts/macos-sign.sh`](../scripts/macos-sign.sh) on each
macOS archive:

- Imports the certificate into a temporary keychain (deleted afterward), signs
  `castle` with the hardened runtime and a secure timestamp, submits it via
  `xcrun notarytool` (failing with Apple's log if rejected), and rewrites the
  archive and its `.sha256`.
- The smoke test checks `codesign --verify --strict`, the Developer ID, the
  timestamp, and Apple's notarization ticket.
- Only the `sign` job has the secrets, keeping them away from build scripts and
  npm packages.
- Release tags and manual runs sign with the Developer ID; pull requests sign a
  copy ad hoc to test the job and ship unsigned.
- Without secrets, releases ship unsigned; partial secret configuration fails
  the run.
- No `.dmg` or `.pkg` is shipped for stapled tickets: a `.dmg` adds overhead for
  a single binary, a `.pkg` requires a second (Developer ID Installer)
  certificate, and `curl` and Homebrew installs do not need a stapled ticket.
- Locally: `MACOS_SIGN_IDENTITY=- scripts/macos-sign.sh dist/<archive>` signs ad
  hoc, and `scripts/release-smoke.sh <castle> --signed` checks it. On
  macOS 27 or later the smoke test also mounts a temporary store, reads
  a file and unmounts it when the binary can run on that host.

One-time maintainer setup:

1. Join the [Apple Developer Program](https://developer.apple.com/programs/)
   (Account Holder role required to create the certificate).
2. In Keychain Access, open *Certificate Assistant -> Request a Certificate From
   a Certificate Authority* and save the CSR to disk.
3. At [Apple Certificates](https://developer.apple.com/account/resources/certificates/list),
   create a **Developer ID Application** certificate (G2 Sub-CA) from that CSR,
   download it, and open it to add it to the login keychain.
4. In Keychain Access (*My Certificates*), export
   *Developer ID Application: <name> (<team ID>)* with its private key as a
   `.p12` file using a strong password.
5. In [App Store Connect](https://appstoreconnect.apple.com/access/integrations/api)
   (*Users and Access -> Integrations*), create a **Team Key** with the
   **Developer** role. Download its `.p8` file (possible once) and note its Key
   ID and Issuer ID.
6. Set the GitHub Actions secrets in a checkout:

   ```sh
   base64 < developer-id.p12 | tr -d '\n' | gh secret set MACOS_CERTIFICATE
   gh secret set MACOS_CERTIFICATE_PASSWORD        # prompts for password
   gh secret set APPLE_API_KEY < AuthKey_<key ID>.p8
   gh secret set APPLE_API_KEY_ID --body '<key ID>'
   gh secret set APPLE_API_ISSUER_ID --body '<issuer ID>'
   ```

7. Delete or safely store the `.p12` and `.p8` files.
8. Test without publishing via `gh workflow run release.yml` and check that the
   `sign` jobs log `signed and notarized castle-<version>-<target>`.

The certificate is valid for five years. Previously signed binaries stay valid
(thanks to the timestamp); on renewal, update `MACOS_CERTIFICATE` and
`MACOS_CERTIFICATE_PASSWORD`.
