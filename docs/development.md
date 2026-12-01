# Development

Common tasks are in the [`justfile`](../justfile); `just` lists them.

| command               | does                                                        |
|-----------------------|-------------------------------------------------------------|
| `just ci`             | the same checks as CI: fmt, clippy, frontend, docs, tests   |
| `just test`           | run the tests                                               |
| `just try <dirs>`     | ingest into a repo-local `.dev/store` (never your real one) |
| `just run <args>`     | run castle against the dev store                            |
| `just serve`          | web UI for the dev store                                    |
| `just dev`            | web UI with hot reload against the dev store                |
| `just check-frontend` | type-check the frontend and run `astryx doctor`             |
| `just docs`           | the docs website with live reload                           |
| `just docs-build`     | test and build the docs website, check links and anchors    |
| `just places`         | regenerate `data/places.tsv` and `data/countries.tsv`       |
| `just basemap`        | regenerate the web UI's world map                           |
| `just reset`          | delete the dev store                                        |
| `just scale [N]`      | time castle on a made-up corpus ([performance](performance.md)) |

`nix develop` gives a shell with Rust, Bun, `just` and the optional tools.
Packaging and releases: [Installing](install.md).

## CI

GitHub's macOS runners are scarce: jobs often wait long enough to be
cancelled. So CI ([`ci.yml`](../.github/workflows/ci.yml)) and the Nix build
([`nix.yml`](../.github/workflows/nix.yml)) run on macOS only when it matters:

| when                             | Linux | macOS                  |
|----------------------------------|-------|------------------------|
| pull requests, pushes to `main`  | yes   | no                     |
| release tags (before publishing) | yes   | yes                    |
| weekly on `main` (Mondays)       | yes   | yes                    |
| on request                       | yes   | if asked (the default) |

- On request: `gh workflow run ci.yml -f include-macos=true` (or `nix.yml`),
  with `--ref <branch>` for a branch.
- A release is published only once both pass on macOS
  ([making a release](install.md#making-a-release)).
- Otherwise `just ci` on a Mac covers the tests on macOS, and `nix build`
  there the Nix build.

## Frontend

- Lives in [`frontend/`](../frontend): React, TypeScript, Vite and the
  [Astryx](https://github.com/meta/astryx) design system.
- Conventions are in [`frontend/AGENTS.md`](../frontend/AGENTS.md).
- `build.rs` builds it into `frontend/dist` with Bun; the binary embeds it.
- The theme, `frontend/src/themes/castle`, is Astryx's neutral theme with a few
  changes, built ahead of time. After changing it or upgrading Astryx, run
  `bunx astryx theme build src/themes/castle/castleTheme.ts` in `frontend/` and
  commit what it writes; `astryx doctor` (in `just ci`) checks it is current.
- `CASTLE_WEB_TOKEN` fixes the sign-in token. For development only.

## Docs website

- [buntec.github.io/castle](https://buntec.github.io/castle/), built by
  [`site/`](../site) with Astro Starlight and Bun.
- Renders `docs/*.md` and the README in place: the page title is the `# `
  heading, links to other docs become site pages, links to other repo files
  go to GitHub. Nothing is copied, so editing a doc is enough.
- Sidebar groups are in `site/astro.config.ts`; a doc not listed there shows
  under "More".
- `just docs` reloads pages as docs change, but the sidebar only on restart:
  restart it after adding or removing a doc.
- The build fails on a broken link or anchor, a relative image (not served
  yet), or anything loaded from another host (`site/scripts/check-site.ts`).
  Astro's telemetry is off.
- The Docs workflow builds it on every pull request (docs link to files
  anywhere in the repo) and deploys it to GitHub Pages from `main`.

## Place names

`data/places.tsv` and `data/countries.tsv` are generated from GeoNames by
`scripts/places.py`, which downloads the current data.

## World map

`frontend/src/map/world.json`, the web UI's map, is generated from Natural
Earth's 1:50m countries (public domain) by `scripts/basemap.py`. Outlines are
rounded to 0.01° (about 1 km): some 550 KB in the binary.

## Optional tools in tests

- Tests that need `pdftotext`, `djvutxt`, `tesseract`, `ffmpeg` or `ffprobe`
  are skipped where the tool is missing.
- Exception: on Linux with `CI` set, the OCR and ffmpeg tests fail instead.
  CI installs the tools there, so they really run.
- The HEIC preview test needs ffmpeg 8.1 or later (7.1 for untiled HEIC);
  with an older one it checks only that there is no preview. CI installs
  ffmpeg with Homebrew on macOS, so it runs in full there. Its fixtures
  in `testdata/` are generated gradients, made HEIC with macOS `sips`.

## Performance

[Performance](performance.md): how castle scales to hundreds of thousands
of files, measured with `just scale`, and how to measure it again.

## Store format fixture

- `testdata/store-v1` is a [format 1](store-format.md) store with made-up
  content. `src/format_tests.rs` checks that castle reads, replays, rebuilds
  and verifies it, and writes its records byte for byte the same.
- Never change it to make a test pass: a failure there means the store
  format changed, which needs a new format version.

## Done so far

- [x] Tags and corrections as log records
- [x] Replication: copy missing blobs and log records to a second store, also over SSH
- [x] `castle remove` leaves no source paths in the log
- [x] EXIF inside camera RAW files (CR2, CR3, NEF, ARW, DNG, ORF, RW2, RAF, …)
- [x] Non-UTF-8 paths are kept exactly
- [x] Web UI: previews of HEIC and RAW photos and of videos
- [x] Web UI: a map of results with an offline basemap, and area search
- [x] Similar photos: `dups --similar` and in the web UI, by perceptual hash
- [x] Web UI: tag and correct many files at once
- [x] Web UI: a timeline of the results, to narrow a search by date
- [x] Packaging: release workflow, Homebrew formula, Nix flake
