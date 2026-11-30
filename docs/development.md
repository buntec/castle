# Development

Common tasks are in the [`justfile`](../justfile); `just` lists them.

| command               | does                                                        |
|-----------------------|-------------------------------------------------------------|
| `just ci`             | the same checks as CI: fmt, clippy, frontend, tests         |
| `just test`           | run the tests                                               |
| `just try <dirs>`     | ingest into a repo-local `.dev/store` (never your real one) |
| `just run <args>`     | run castle against the dev store                            |
| `just serve`          | web UI for the dev store                                    |
| `just dev`            | web UI with hot reload against the dev store                |
| `just check-frontend` | type-check the frontend and run `astryx doctor`             |
| `just places`         | regenerate `data/places.tsv` and `data/countries.tsv`       |
| `just basemap`        | regenerate the web UI's world map                           |
| `just reset`          | delete the dev store                                        |
| `just scale [N]`      | time castle on a made-up corpus ([performance](performance.md)) |

`nix develop` gives a shell with Rust, Bun, `just` and the optional tools.
Packaging and releases: [Installing](install.md).

## Frontend

- Lives in [`frontend/`](../frontend): React, TypeScript, Vite and the
  [Astryx](https://github.com/meta/astryx) design system.
- Conventions are in [`frontend/AGENTS.md`](../frontend/AGENTS.md).
- `build.rs` builds it into `frontend/dist` with Bun; the binary embeds it.
- `CASTLE_WEB_TOKEN` fixes the sign-in token. For development only.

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
