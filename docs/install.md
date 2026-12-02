# Installing

| Method | Requirements | Command |
|--------|--------------|---------|
| Release binary | None | Download from [GitHub Releases][releases] |
| Homebrew | Tap below | `brew install buntec/tap/castle` |
| Nix | Flakes enabled | `nix profile add github:buntec/castle` |
| From source | Rust, [Bun], git checkout | `cargo install --path . --locked` |

[releases]: https://github.com/buntec/castle/releases
[Bun]: https://bun.sh

Every build embeds the web UI (`castle serve`) in the single binary.

`castle replicate HOST:PATH` also requires `castle` on the remote host (see
[Replicating over SSH](commands.md#to-another-machine)); the static Linux binary
is usually the simplest way to install it there.

## Release binaries

| Platform | Archive |
|----------|---------|
| macOS (Apple silicon) | `castle-<version>-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `castle-<version>-x86_64-apple-darwin.tar.gz` |
| Linux (x86_64) | `castle-<version>-x86_64-unknown-linux-musl.tar.gz` |
| Linux (arm64) | `castle-<version>-aarch64-unknown-linux-musl.tar.gz` |

- Linux binaries are statically linked (musl) and run on any distribution.
- Each archive has a `.sha256` file; `SHA256SUMS` lists all archives.

```sh
v=0.3.0 t=aarch64-apple-darwin
curl -fLO https://github.com/buntec/castle/releases/download/v$v/castle-$v-$t.tar.gz
curl -fLO https://github.com/buntec/castle/releases/download/v$v/castle-$v-$t.tar.gz.sha256
shasum -a 256 -c castle-$v-$t.tar.gz.sha256     # Linux: sha256sum -c
tar xzf castle-$v-$t.tar.gz
mkdir -p ~/.local/bin && install castle-$v-$t/castle ~/.local/bin/
```

macOS binaries are signed with a Developer ID and notarized by Apple once
[signing](#signing-and-notarizing-macos-binaries) is configured (`v0.1.0` is
unsigned).

- Browser downloads are quarantined by macOS. A notarized `castle` binary runs after an online notarization check on first launch (bare binaries cannot carry stapled tickets).
- If offline on first launch, or using an unsigned release, clear quarantine with `xattr -d com.apple.quarantine castle`.
- Downloads via `curl` and Homebrew are not quarantined.
- Verify a binary with `spctl -a -vv -t install castle` (expects `source=Notarized Developer ID`).

## Homebrew

Each release ships a `castle.rb` formula for macOS and Linux in the
`buntec/homebrew-tap` repository:

```sh
brew install buntec/tap/castle
```

- If Homebrew rejects an untrusted tap, run `brew trust buntec/tap`.
- Formula caveats list the optional tools to install with `brew install`.

Tap automation:

- The release workflow renders `castle.rb` from [`packaging/homebrew/castle.rb`](../packaging/homebrew/castle.rb) using `packaging/homebrew/render.sh <version> SHA256SUMS` and commits `Formula/castle.rb` to the tap via the `HOMEBREW_TAP_TOKEN` secret. Pre-releases do not update the tap.
- `HOMEBREW_TAP` overrides the target tap repository. Without a token, copy `castle.rb` from the release into the tap manually.

## Nix

```sh
nix run github:buntec/castle -- --help     # run without installing
nix profile add github:buntec/castle       # install (older Nix: profile install)
nix develop                                # dev shell in a checkout
```

- The dev shell includes Rust, Bun, `just`, and all optional tools.
- The Nix package dynamically links nixpkgs' SQLite (per nixpkgs policy); other builds use rusqlite's bundled SQLite.
- `nix build` smoke-tests the built binary against a temporary store.
- `nix flake check` also validates the [Home Manager module](#home-manager) without Home Manager via [`nix/home-manager-check.nix`](../nix/home-manager-check.nix).
- The frontend's npm dependencies are a fixed-output derivation. When `frontend/bun.lock` changes, update `outputHash` in [`nix/package.nix`](../nix/package.nix) with the hash reported by `nix build` (Nix CI fails until updated).

### Home Manager

The flake exports `homeManagerModules.default` (aliased as `homeModules.default`).
It installs Castle, generates the [config file](config.md), and wires `[tools]`
to Nix store paths without adding those tools to your `PATH`:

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

- Setting a `tools.*` option to `null` omits it from `[tools]`; explicit entries in `settings.tools` take precedence.
- `package` defaults to the flake's build (using its locked nixpkgs). Set `inputs.castle.inputs.nixpkgs.follows = "nixpkgs"` to build against yours, or `package = null` to manage only the config file.
- The generated config is validated with `castle config` at build time (skipped when cross-compiling or when `package = null`), so unknown keys, invalid types, or packages missing the expected binary (e.g., `pkgs.poppler` instead of `pkgs.poppler-utils`) fail `home-manager switch`.
- The config is written under Home Manager's `xdg.configHome`. If you customize `xdg.configHome`, also set `xdg.enable = true` so `XDG_CONFIG_HOME` is exported for Castle.
- Home Manager manages the file read-only, and `castle config init` will not touch it. Migrate any existing `config.toml` into `settings` first.
- Run `castle reindex` after enabling a new tool (`--ocr` for OCR).

#### The web UI in the background

Setting `service.enable = true` runs `castle serve` at login, matching
[`castle service install`](web-ui.md#in-the-background):

```nix
programs.castle.service = {
  enable = true;
  tailscale = true;                  # pass --tailscale to the service
};
```

| Option | Default | Effect |
|--------|---------|--------|
| `service.enable` | `false` | Creates the launchd agent or systemd user unit |
| `service.tailscale` | `false` | Passes `--tailscale` to the service; `false` defers to `settings.serve.tailscale` |
| `service.environment` | `{ }` | Extra or overridden environment variables for the service |

- Uses the same label (`com.castle.serve`), unit (`castle-serve.service`), restart policy, stop timeout, log location, and sign-in link file as `castle service`, so `castle service open`, `status`, and `restart` work as usual.
- `castle service install` and `uninstall` refuse to modify a Home Manager service (detected via `CASTLE_SERVICE_MANAGER=home-manager`). Disable it with `service.enable = false`.
- Because the unit references the Nix store paths of both `castle` and the config file, `home-manager switch` restarts it on upgrades or config changes (on Linux, assuming the default `systemd.user.startServices`). Each restart generates a new sign-in link; run `castle service open` to sign in again.
- Service `PATH` includes your Home Manager profile `bin` followed by system paths (plus `/run/wrappers/bin` first on NixOS) so `tailscale` and any unconfigured tools on `PATH` are found.
- With `xdg.enable = true`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, and `XDG_STATE_HOME` are passed through from Home Manager. If you export custom XDG variables or `CASTLE_STORE` in your shell profile instead, pass them via `service.environment` so the service and CLI agree on file locations.
- Requires a non-null `package`. Supported on macOS and Linux.
- Run `castle service uninstall` first if you previously installed a service outside Home Manager.

## From source

Requires stable Rust and Bun (`build.rs` builds the web UI with Bun):

```sh
git clone https://github.com/buntec/castle && cd castle
cargo install --path . --locked     # or: just install
```

## Optional tools

Castle uses these tools when found on `PATH` or configured under `[tools]` in
the [config file](config.md). Run `castle reindex` after installing a tool
(`--ocr` for OCR).

| Tool | Enables |
|------|---------|
| `pdftotext` (poppler) | PDF text extraction |
| `djvutxt` (djvulibre) | DjVu text extraction |
| `ffprobe` (ffmpeg) | Video capture time, GPS, and camera metadata |
| `ffmpeg` (8.1+ for HEIC) | Video and HEIC previews, similar HEIC detection, HEIC OCR |
| poppler + `tesseract` | OCR for scanned PDFs and document photos (`--ocr`, `castle ocr`, web UI) |

```sh
brew install poppler djvulibre ffmpeg tesseract                       # macOS
sudo apt install poppler-utils djvulibre-bin ffmpeg tesseract-ocr     # Debian / Ubuntu
```

## Making a release

1. Bump `version` in `Cargo.toml` (and update `Cargo.lock` with `cargo check`), then merge to `main`.
2. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
3. [`release.yml`](../.github/workflows/release.yml) verifies the tag matches `Cargo.toml`, builds all four targets with [`scripts/release-build.sh`](../scripts/release-build.sh), runs [`scripts/release-smoke.sh`](../scripts/release-smoke.sh) (linkage checks and a test run against a temporary store), and—once CI and the Nix build pass on Linux and macOS (see [CI](development.md#ci))—publishes the archives, `SHA256SUMS`, and `castle.rb` to GitHub Releases and updates the Homebrew tap. When signing secrets are configured, a dedicated `sign` job signs and notarizes the macOS binaries before checksums and the formula are generated.

- Tags containing `-` (e.g. `v0.2.0-rc.1`) publish as pre-releases and skip the Homebrew tap update.
- If only the tap update fails, re-run that job; the GitHub release stays intact.
- If macOS checks fail on a tag, nothing is published: fix on `main`, delete the tag (`git push --delete origin v0.2.0`), re-tag, and push.

Pull requests touching the release workflow or packaging run the build jobs
without publishing. Run `scripts/release-build.sh <target>` locally to build an
archive into `dist/`.

## Signing and notarizing macOS binaries

The `sign` job runs [`scripts/macos-sign.sh`](../scripts/macos-sign.sh) on each
macOS archive:

- Imports the signing certificate into a temporary keychain (deleted on exit), signs `castle` with the hardened runtime and a secure timestamp, submits it via `xcrun notarytool` (failing with Apple's log if rejected), and rewrites the archive and `.sha256`.
- The smoke test verifies `codesign --verify --strict`, the Developer ID, timestamp, and notarization ticket.
- Only the `sign` job receives signing secrets, isolating them from build scripts and npm dependencies.
- Release tags and manual runs sign with the Developer ID; pull requests test the job with ad-hoc signing and publish unsigned artifacts.
- If no signing secrets are set, releases proceed unsigned; partial secret configuration fails the run.
- Castle distributes `.tar.gz` archives rather than `.dmg`/`.pkg` installers because single-binary downloads via `curl` and Homebrew do not need stapled tickets.
- Local ad-hoc signing test: `MACOS_SIGN_IDENTITY=- scripts/macos-sign.sh dist/<archive>`, verified with `scripts/release-smoke.sh <castle> --signed`.

One-time maintainer setup:

1. Join the [Apple Developer Program](https://developer.apple.com/programs/) (Account Holder role required to create the certificate).
2. In Keychain Access, open *Certificate Assistant -> Request a Certificate From a Certificate Authority* and save the CSR to disk.
3. Under [Apple Certificates](https://developer.apple.com/account/resources/certificates/list), create a **Developer ID Application** certificate (G2 Sub-CA) from the CSR, download it, and open it to add it to your login keychain.
4. In Keychain Access (*My Certificates*), export *Developer ID Application: <name> (<team ID>)* with its private key as a `.p12` file using a strong password.
5. In [App Store Connect](https://appstoreconnect.apple.com/access/integrations/api) (*Users and Access -> Integrations*), create a **Team Key** with the **Developer** role. Download the `.p8` file (available once) and record the Key ID and Issuer ID.
6. Upload the GitHub Actions secrets:

   ```sh
   base64 < developer-id.p12 | tr -d '\n' | gh secret set MACOS_CERTIFICATE
   gh secret set MACOS_CERTIFICATE_PASSWORD        # prompts for password
   gh secret set APPLE_API_KEY < AuthKey_<key ID>.p8
   gh secret set APPLE_API_KEY_ID --body '<key ID>'
   gh secret set APPLE_API_ISSUER_ID --body '<issuer ID>'
   ```

7. Delete or securely store the `.p12` and `.p8` files.
8. Test without publishing via `gh workflow run release.yml` and confirm the `sign` job logs `signed and notarized castle-<version>-<target>`.

Developer ID certificates expire after five years. Previously signed binaries
remain valid thanks to the secure timestamp; upon renewal, update
`MACOS_CERTIFICATE` and `MACOS_CERTIFICATE_PASSWORD`.
