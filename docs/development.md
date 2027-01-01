# Development

Common tasks live in the [`justfile`](../justfile); run `just` to list them.

| Command | Purpose |
|---------|---------|
| `just ci` | Full CI checks: fmt, clippy, frontend, docs, tests |
| `just test` | Run Rust tests |
| `just try <dirs>` | Ingest into a repo-local `.dev/store` (never your real store) |
| `just run <args>` | Run Castle against `.dev/store` |
| `just serve` | Start the web UI for `.dev/store` |
| `just seed` | Create `.dev/store` from the [README video](#readme-video) samples and dev-only audio if missing. The first run takes about a minute and needs Chromium (installed automatically), `ffmpeg` and `zip`. |
| `just dev` | Seed the store if missing, then start the backend and Vite with hot reload. If seeding fails, start empty. Use `just try <dirs>` to add files or `just reset` to retry on the next run. |
| `just check-frontend` | Type-check, test, and run `astryx doctor` on `frontend/` |
| `bun scripts/readme-video/check-bulk-actions.ts` | Check bulk actions and the similarity slider in Chromium while `just dev` runs with the demo samples. |
| `bun scripts/readme-video/check-phone-scan.ts` | Check Space, focus, Undo, the shared Auto capture switch, phone guidance and its colors, pairing across saves and closed scanners and duplicate detection after a cancelled shot in Chromium or pass `--firefox` to run in Firefox. Requires `just dev`. Uses a simulated relay, a synthetic camera and encrypted test pages. Pass `--shots=DIR` to keep screenshots of each hint in light and dark mode. |
| `bun scripts/readme-video/check-scan-documents.ts` | Check splitting a scan into documents with N, by pointer, touch and keyboard, saving them one by one and retrying in the middle, in Chromium or pass `--firefox` to run in Firefox. Requires `just dev`. Uses a synthetic camera and stubbed uploads. |
| `bun scripts/readme-video/check-table-top-scan.ts` | Scan and save whole batches with a desktop tab and a phone tab through the real relay, including closing and reopening the scanner with one pairing, requests lost while closing, approving or unpairing, lost contact, a suspended phone or computer, keys pressed early, Undo, a failed save and signing out. Runs without `just dev`, in a temporary store. Builds Castle unless `CASTLE_BIN` names a binary. Uses a synthetic camera and a stand-in for Tailscale. Pass `--firefox` or `--webkit` for the desktop tab, or scenario names to run only those. |
| `bun scripts/readme-video/check-scan-preview.ts` | Check the pages beside the form when saving a scan: every paper and fit, wide and narrow windows, many pages, a batch with a failed save, and a page that can't be prepared. Runs without `just dev`, in a temporary store. Builds Castle unless `CASTLE_BIN` names a binary. Uses a synthetic camera. Pass `--firefox` or `--webkit`, `--shots=DIR` to keep screenshots, or scenario names to run only those. |
| `bun scripts/readme-video/check-searchable-scan.ts` | Check PDF rendering, stale OCR previews, when Save is enabled, image-only saving and byte-identical retries in Chromium. Requires `just dev`, Poppler and Tesseract with English data. Uses a simulated camera and real OCR with stubbed store uploads. |
| `just docs` | Serve the docs website locally with live reload |
| `just docs-build` | Check, test, build the docs site, and verify links and anchors |
| `just places` | Regenerate `data/places.tsv` and `data/countries.tsv` |
| `just basemap` | Regenerate the web UI's offline world map |
| `just reset` | Delete `.dev/` |
| `just scale [N]` | Benchmark on a synthetic corpus ([Performance](performance.md)) |

Seeding skips existing stores. To get new samples, run `just reset` (deletes
`.dev/`), then `just seed` or `just dev`. The two tagged albums and a simulated
voice memo use synthesized tones. Their cache in `target/dev-audio` survives
resets and stays separate from the README video. If you already have the video
samples, the first seed with audio needs only `ffmpeg` to generate the clips.

Once both caches are current, seeding needs no browser, `ffmpeg` or `zip`.
To regenerate both sets, run `just reset` followed by `READMEVIDEO_FRESH=1 just seed`.

Run `nix develop` for a shell with Rust, Bun, `just`, and all optional tools.
Packaging and releases: [Installing](install.md).

## CI

GitHub macOS runners are scarce and frequently queue to timeout, so
[`ci.yml`](../.github/workflows/ci.yml) and
[`nix.yml`](../.github/workflows/nix.yml) run on macOS selectively:

| Trigger | Linux | macOS |
|---------|-------|-------|
| Pull requests, pushes to `main` | Yes | No |
| Release tags (before publishing) | Yes | Yes |
| Weekly on `main` (Mondays) | Yes | Yes |
| Manual dispatch | Yes | Optional (default: yes) |

- On request: `gh workflow run ci.yml -f include-macos=true` (or `nix.yml`),
  with `--ref <branch>` for a branch.
- Releases publish only once both pass on macOS (see
  [Making a release](install.md#making-a-release)).
- Locally on macOS, `just ci` covers tests and `nix build` covers the Nix build.

## Dependency updates

- Dependabot ([`dependabot.yml`](../.github/dependabot.yml)) opens monthly
  pull requests for Cargo, `frontend/`, `site/` and GitHub Actions. Minor and
  patch releases are grouped.
- Security fix pull requests are a repository setting and open as advisories
  appear. Dependabot doesn't support them for Bun, so they don't cover
  `frontend/` and `site/`.
- `frontend/` updates fail the Nix build until you update `outputHash`
  ([Nix](install.md#nix)). Astryx updates also need the
  [theme recompiled](#frontend).
- Update by hand: `fuser` ([pinned](#testing-mounts)), `flake.lock` and
  `scripts/readme-video/`.

## Testing mounts

- `cargo test --locked --test mount` runs against temporary stores using
  Linux FUSE or macOS 27+ NFS. Use a session that permits mounts. Older
  Macs print the skip reason and check the version error before store access.
- The scheduled [December 14 CI run](https://github.com/buntec/castle/actions/runs/49402043314)
  used macOS 26.7.3 for `macos-latest`. Until runners reach 27, test the
  NFS backend and [signed binaries](install.md#signing-and-notarizing-macos-binaries)
  locally.
- Keep `fuser` pinned while `experimental-macos-nfs` is experimental. On
  upgrades check its `docs/macos-nfs.md`, including cache and unmount behavior.
- On macOS, run `just seed`, `mkdir -p .dev/mnt`, then `just run mount .dev/mnt`.
  In another terminal run `open .dev/mnt`. Check Finder, Quick Look, Preview,
  video seeks, recursive grep and sleep/wake. Check ingest and removal with
  made-up files. Repeat with Finder open for Ctrl-C, SIGTERM and SIGKILL.
  Verify the mount disappears each time and check for OS caches outside
  the store (see [mount privacy](commands.md#mount)).

## Frontend

- Lives in [`frontend/`](../frontend): React, TypeScript, Vite, and the
  [Astryx](https://github.com/meta/astryx) design system (conventions in
  [`frontend/AGENTS.md`](../frontend/AGENTS.md)).
- `build.rs` builds `frontend/dist` with Bun; the binary embeds it.
- The theme in `frontend/src/themes/castle` is compiled ahead of time from
  Astryx's neutral theme. After editing it or upgrading Astryx, run
  `bunx astryx theme build src/themes/castle/castleTheme.ts` in `frontend/` and
  commit the output (`astryx doctor` checks it in `just ci`).
- `CASTLE_WEB_TOKEN` fixes the sign-in link's token for development only; `serve --service` ignores it.

### Testing Scan on devices

Start with a fresh browser profile and a temporary store. From the
repository root, run the following in a shell. Ingesting an empty folder
creates the store. Open the printed sign-in link in the test profile.

```sh
(
  set -e
  work=$(mktemp -d)
  echo "Test directory: $work"
  export CASTLE_STORE="$work/store" XDG_DATA_HOME="$work/data"
  export CASTLE_CONFIG="$work/config.toml"
  touch "$CASTLE_CONFIG"
  mkdir "$work/empty"
  cargo run --locked -- ingest "$work/empty"
  cargo run --locked -- serve --no-open --no-tailscale
)
```

For phone tests, repeat with `--tailscale` in place of `--no-tailscale`
after [setting up the tailnet](web-ui.md#over-tailscale). Stop the test
server with Ctrl+C. The printed directory holds the test store and any
tailnet login secret. Remove it when you finish testing.

Use made-up printed pages. For example, put “Electricity invoice” and
“2026-12-15” at the top of both sheets. Print “Jasmine” on the first
and “Cinnamon” on the second in otherwise identical paragraphs.
Follow [the scanning guide](web-ui.md#scanning-pages).
Record the camera, actual resolution, OS, browser, assistive
technology and any simulated conditions with the results.

- On a laptop, deny permission, grant it and retry. Dim the light and
  check the hint. Hold the first sheet steady for one capture. Move it
  around, then remove it for a second before presenting the similar page.
  Check the count, fine print and crop at full zoom.
- On a signed-in phone, rotate mid-scan. Drag a crop corner and reorder
  by touch. Repeat with the keyboard using Space, Alt+arrow and Undo.
  With a screen reader, check that the permission error, capture count,
  save progress and result are announced. Check focus after cancelling
  a crop, applying a name and dismissing export.
- Pair a separate signed-out phone with the **Scan** QR. Verify matching
  codes and explicit approval. Interrupt a transfer, reconnect and check
  for a single receipt. Check that review pauses capture and a cancelled
  retake leaves the old page. Let a tab sleep and check recovery.
- With the phone on a stand and a short auto-lock time, check that its screen
  stays on between shots, during review and after switching apps and back.
  Repeat without touching the phone after pairing, and in low power mode.
  Check that it locks as usual after closing the scanner and after **Unpair**. Listen for the rising
  notes on each page and the low ones on an interrupted transfer, in each
  desktop browser. Blur a shot and cut off an edge, and check that both are
  obvious in the phone panel. Turn **Sounds** off and reload.
- Pair a real phone, scan a page and close the scanner. Lock the phone, wait
  several minutes, unlock it and reopen the scanner. Check that the camera
  returns without a new code and which taps the browser asks for. Repeat with
  the scanner opened before unlocking, with the phone locked during a scan, and
  after a night. Use Safari on an iPhone and Chrome on Android.
- Scan a few sheets with **Auto capture** switched on from the computer, without
  touching the phone. Check that the guidance in the panel is readable and
  keeps up. Open a page and return, in dim light too, and check that the sheet
  in view isn't captured twice. Undo, delete and shoot without an outline.
  Each time, check that both switches go off and the panel says why.
- Scan a stack of three documents in one go, with N before each new one. Split
  and merge between thumbnails by touch, and drag a page over a boundary.
  Save the first document, go **Back**, then save the rest. Check the page
  count of each PDF and that the phone stays paired until the last one.
- Try naming, then save with OCR and originals. Interrupt the upload
  after the PDF arrives. Retry with **Save and scan next**. Check that
  the phone stays paired and the undo history is empty. With **Auto
  capture** on and the last sheet still in view, check that it resumes
  and doesn't capture the sheet again. Replace the sheet, check the fresh PDF
  name and confirm that a final **Save** turns the phone's camera off but keeps
  it paired for the next **Scan**.
- Search for “Jasmine” and check both words in page order in a searchable
  download. Repeat without OCR tools and verify ordinary save, download
  and **Add files** still work.
- On a low-memory phone, increase batch size gradually. Record where
  capture, rendering or downloading fails. Discard the scan and check
  that the camera stops. Reopen and check that the camera starts with
  an empty strip. Check browser storage for drafts and the network
  inspector for any requests outside Castle.

## Docs website

- [buntec.github.io/castle](https://buntec.github.io/castle/), built from
  [`site/`](../site) with Astro Starlight and Bun.
- Renders `docs/*.md` in place with `docs/index.md` as the landing page: page
  titles come from `# ` headings, doc links become site URLs, and other repo
  links point to GitHub. Nothing is copied into `site/`.
- Sidebar groups live in `site/astro.config.ts`; unlisted docs appear under
  **More**.
- `just docs` hot-reloads page edits, but requires a restart to update the
  sidebar after adding or removing a doc.
- `just docs-build` (`site/scripts/check-site.ts`) fails on broken links or
  anchors (including inbound links from `README.md` and `skills/*/SKILL.md`),
  relative images (not served yet), or third-party asset requests. Astro
  telemetry is off.
- The Docs workflow builds and validates the site on every pull request and
  deploys to GitHub Pages from `main`.

## README video

`just readme-video` records the web UI demo in the README to
`target/readme-video.mp4` (`scripts/readme-video/`, Playwright and `ffmpeg`;
also needs `zip`).

- Everything in it is made up: photos painted on a canvas with EXIF dates and
  places, PDFs printed by Chromium, a scan without text, an EPUB and two clips
  (`samples.ts`), plus identical copies and similar versions of some for the
  Duplicates page, uploaded as device `laptop` under `/Users/sam`. Samples are
  cached in `target/demo-samples` (`READMEVIDEO_FRESH=1` remakes them).
  `just reset` keeps this cache.
- `castle serve` runs on a temporary store with a made-up `HOME` and no
  config. Two pages, dark and light, go through the scenes (`scenes.ts`) in
  step; the video wipes between them at each scene's end.
- It stops if a page's DOM or storage, or the video file, contains your user
  name, full name, host name, home or the temporary paths.
- Upload the MP4 by dropping it into a GitHub comment box, then put the
  `https://github.com/user-attachments/assets/…` link on its own line in the
  README.
- The map scene's box assumes the samples and the 1440×900 viewport; the scene
  checks the count it finds. Other scenes check file, duplicate and group
  counts too: update them in `scenes.ts` when the samples change.

## Place names

`scripts/places.py` downloads GeoNames data and regenerates `data/places.tsv`
and `data/countries.tsv`.

## World map

`scripts/basemap.py` downloads Natural Earth 1:50m countries (public domain) and
writes `frontend/src/map/world.json`, rounding outlines to 0.01° (~1 km, ~550 KB
in the binary).

## Optional tools in tests

- Tests needing `pdftotext`, `djvutxt`, `tesseract`, `ffmpeg`, `ffprobe`,
  `bsdtar`, or `restic` are skipped locally when the tool is missing. Other backup and
  restore tests use a fake `restic`. The real round trip needs restic 0.17+.
- On Linux with `CI` set, OCR, FFmpeg, bsdtar and restic tests fail instead because CI
  installs those tools. CI installs a restic release binary: Ubuntu's restic
  is too old for `castle restore`.
- The HEIC preview test requires `ffmpeg` 8.1+ (7.1 for untiled HEIC); older
  versions check only that no preview is returned. macOS CI installs Homebrew's
  `ffmpeg` so the full test runs. Fixtures in `testdata/` are synthetic
  gradients made HEIC with macOS `sips`.

## Performance

See [Performance](performance.md) for 100k/500k synthetic benchmarks and
`just scale` usage.

## Store format fixture

- `testdata/store-v1` is a synthetic [Store format 1](store-format.md) store.
  `src/format_tests.rs` verifies reading, replaying, rebuilding, verifying, and
  byte-for-byte record encoding against it.
- Never modify `testdata/store-v1` to make a test pass: a failure indicates a
  format change requiring a new format version.
