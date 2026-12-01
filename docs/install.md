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
v=0.3.0 t=aarch64-apple-darwin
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
- `nix flake check` also checks the [Home Manager module](#home-manager),
  without Home Manager: [`nix/home-manager-check.nix`](../nix/home-manager-check.nix)
  evaluates it with stand-ins for the options it sets and builds its config
  files.
- The web UI's npm packages are a fixed-output derivation. After
  `frontend/bun.lock` changes, update `outputHash` in
  [`nix/package.nix`](../nix/package.nix): build, and copy the hash that
  `nix build` reports. The Nix CI workflow fails until then.

### Home Manager

The flake has a Home Manager module, `homeManagerModules.default` (also
`homeModules.default`). It installs castle, writes its
[config file](config.md) and points `[tools]` at the optional tools in the
Nix store, so they are not added to your `PATH`.

```nix
{
  inputs.castle.url = "github:buntec/castle";
  # in your Home Manager modules:
  imports = [ inputs.castle.homeManagerModules.default ];
  programs.castle = {
    enable = true;
    settings = {                     # config.toml, as Nix
      store = "~/archive/castle";
      ocr.languages = [ "deu" "eng" ];
      serve.open_browser = false;
    };
    tools.djvulibre = null;          # leave djvutxt to the PATH
  };
}
```

| option            | default                          | sets in `[tools]`                  |
|-------------------|----------------------------------|------------------------------------|
| `tools.poppler`   | `pkgs.poppler-utils`             | `pdftotext`, `pdfinfo`, `pdftoppm` |
| `tools.djvulibre` | `pkgs.djvulibre`                 | `djvutxt`                          |
| `tools.ffmpeg`    | `pkgs.ffmpeg`                    | `ffprobe`, `ffmpeg`                |
| `tools.tesseract` | `pkgs.tesseract` (all languages) | `tesseract`                        |

- `null` drops a tool from `[tools]`; a path in `settings.tools` wins.
- `package` is castle itself: the flake's, built with the nixpkgs in its lock
  file. `inputs.castle.inputs.nixpkgs.follows = "nixpkgs"` builds it with
  yours instead. `null` manages only the config file.
- The config file is checked with `castle config` when it is built: an
  unknown key or a wrong type fails `home-manager switch`, naming the key.
  Not when cross-compiling, where castle cannot run during the build, nor
  with `package = null`.
- So is each tool path from `tools.*`: a package without that executable
  (say `pkgs.poppler`, not `pkgs.poppler-utils`) fails the build.
- It goes in Home Manager's `xdg.configHome`, but castle reads
  `$XDG_CONFIG_HOME`, else `~/.config`. If you change `xdg.configHome`, set
  `xdg.enable = true` too, which exports `XDG_CONFIG_HOME`.
- Home Manager owns the file: it is read-only, and `castle config init`
  leaves it alone. Move an existing `config.toml` into `settings` first.
- Run `castle reindex` after adding a tool (`--ocr` for OCR), as without Nix.

#### The web UI in the background

`service.enable = true` runs `castle serve` in the background, started at
login, as [`castle service install`](web-ui.md#in-the-background) would:

```nix
programs.castle.service = {
  enable = true;
  tailscale = true;                  # serve the tailnet too: --tailscale
};
```

| option                | default | what                                             |
|-----------------------|---------|--------------------------------------------------|
| `service.enable`      | `false` | the launchd agent or systemd user unit           |
| `service.tailscale`   | `false` | `--tailscale` for the service only; `false` leaves it to `settings.serve.tailscale` |
| `service.environment` | `{ }`   | more environment variables, or other values for those below |

- Same label (`com.castle.serve`), unit (`castle-serve.service`), restart
  policy, stop timeout, log and sign-in link file as `castle service`:
  `castle service open`, `status` and `restart` work with it.
- `castle service install` and `uninstall` refuse it: Home Manager owns it.
  Turn it off with `service.enable = false`. The marker they look for is
  `CASTLE_SERVICE_MANAGER=home-manager` in its environment.
- It runs castle from the Nix store with `--config` naming the config file
  in the store: `home-manager switch` restarts it after a new castle or a
  config change (on Linux, with `systemd.user.startServices` on, the
  default). Each restart makes a new sign-in link: sign in again with
  `castle service open`.
- Its `PATH` is your Home Manager profile's `bin`, then the system's (on
  Linux, NixOS's `/run/wrappers/bin` first), so `tailscale` and tools left
  to the `PATH` are found.
- With `xdg.enable = true` it gets `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and
  `XDG_STATE_HOME` from Home Manager's `xdg`, as your session does. Without,
  none of them (castle's defaults). If you export any yourself (say in
  `.zshrc`), set them in `service.environment` too: otherwise the service
  keeps its sign-in link, login token and default store elsewhere than
  `castle service open` and the other commands look. The same goes for
  `CASTLE_STORE`, which `castle service install` passes on as `--store`.
- Needs `package` (not `null`). macOS and Linux only.
- Before turning it on, remove a service from `castle service install` with
  `castle service uninstall`: its unit file is in Home Manager's way.

## From source

Needs Rust (stable) and Bun: `build.rs` builds the web UI with it.

```sh
git clone https://github.com/buntec/castle && cd castle
cargo install --path . --locked     # or: just install
```

## Optional tools

Used when on `PATH`, or at the paths `[tools]` in the [config file](config.md)
gives. Run `castle reindex` after installing one (`--ocr` for OCR).

| tool                     | for                                 |
|--------------------------|-------------------------------------|
| `pdftotext` (poppler)    | text of PDFs                        |
| `djvutxt` (djvulibre)    | text of DjVu files                  |
| `ffprobe` (ffmpeg)       | capture time, GPS, camera of videos |
| `ffmpeg` (8.1+ for HEIC) | previews of videos and HEIC; similar HEIC; OCR of HEIC |
| poppler + `tesseract`    | OCR of scanned PDFs and photos of documents (`--ocr`, `castle ocr`, web UI) |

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
   It publishes only once CI and the Nix build pass on Linux and macOS
   (run for the tag; pull requests test Linux only, see
   [CI](development.md#ci)), so it may wait for a macOS runner.
   It then updates the tap's formula.
   With the signing secrets set, a separate job signs and notarizes the
   macOS binaries and rewrites their archives before the checksums and the
   formula are made, so these are of the signed binaries.

- A tag with a `-` (`v0.2.0-rc.1`, with that version in `Cargo.toml`) makes
  a pre-release and leaves the tap alone.
- If only the tap update fails, re-run its job: the release stays.
- If the tag's macOS checks fail, nothing is published: fix on `main`, then
  `git push --delete origin v0.2.0`, re-tag and push.

Pull requests that change the release workflow or the packaging run the same
builds without publishing. `scripts/release-build.sh <target>` builds one
archive locally into `dist/`.

## Signing and notarizing macOS binaries

The release workflow's `sign` job runs
[`scripts/macos-sign.sh`](../scripts/macos-sign.sh) on each macOS archive:

- It imports the certificate into a temporary keychain (deleted afterwards),
  signs `castle` with the hardened runtime and a secure timestamp, and
  submits it to Apple's notary service with `xcrun notarytool`. A rejected
  submission fails the run and prints Apple's log. It then rewrites the
  archive and its `.sha256`.
- The smoke test then checks the signature (`codesign --verify --strict`),
  the Developer ID, the timestamp and Apple's notarization ticket.
- The job has the secrets; the build job does not, so build scripts and npm
  packages never see them.
- Release tags and manual runs sign with the Developer ID. Pull requests
  sign a copy ad hoc to test the job, and ship unsigned.
- Without the secrets, the job logs that the binaries ship unsigned, and
  releases work as before. Some but not all of them set fails the run.
- Not shipped: a `.dmg` or `.pkg`, which could carry a stapled ticket. A
  `.dmg` is more to download and unpack for a single binary, a `.pkg` needs a
  second (Developer ID Installer) certificate, and Homebrew and `curl`
  installs never need the ticket.
- Locally: `MACOS_SIGN_IDENTITY=- scripts/macos-sign.sh dist/<archive>`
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
   base64 < developer-id.p12 | tr -d '\n' | gh secret set MACOS_CERTIFICATE
   gh secret set MACOS_CERTIFICATE_PASSWORD        # prompts for the password
   gh secret set APPLE_API_KEY < AuthKey_<key ID>.p8
   gh secret set APPLE_API_KEY_ID --body '<key ID>'
   gh secret set APPLE_API_ISSUER_ID --body '<issuer ID>'
   ```

7. Delete the `.p12` and `.p8` files, or keep them somewhere safe.
8. Try it without publishing: `gh workflow run release.yml`. The `sign`
   jobs' logs say `signed and notarized castle-<version>-<target>`.

The certificate is valid for five years. Binaries signed before it expires
stay valid (the timestamp proves when); renew it and set
`MACOS_CERTIFICATE` and `MACOS_CERTIFICATE_PASSWORD` again.
