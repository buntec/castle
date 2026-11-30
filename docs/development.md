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
| `just reset`          | delete the dev store                                        |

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

## Optional tools in tests

- Tests that need `pdftotext`, `djvutxt`, `tesseract`, `ffmpeg` or `ffprobe`
  are skipped where the tool is missing.
- Exception: on Linux with `CI` set, the OCR and ffmpeg tests fail instead.
  CI installs the tools there, so they really run.
- The HEIC preview test needs ffmpeg 8.1 or later (7.1 for untiled HEIC);
  with an older one it checks only that there is no preview. CI installs
  ffmpeg with Homebrew on macOS, so it runs in full there. Its fixtures
  in `testdata/` are generated gradients, made HEIC with macOS `sips`.
