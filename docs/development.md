# Development

Common tasks live in the [`justfile`](../justfile); run `just` to list them.

| Command | Purpose |
|---------|---------|
| `just ci` | Full CI check suite: fmt, clippy, frontend, docs, tests |
| `just test` | Run Rust tests |
| `just try <dirs>` | Ingest into a repo-local `.dev/store` (never touches your real store) |
| `just run <args>` | Run Castle against `.dev/store` |
| `just serve` | Start the web UI against `.dev/store` |
| `just dev` | Start backend + Vite hot-reload dev server against `.dev/store` |
| `just check-frontend` | Type-check, test, and run `astryx doctor` on `frontend/` |
| `just docs` | Serve the docs website locally with live reload |
| `just docs-build` | Type-check, test, build the docs site, and verify links and anchors |
| `just places` | Regenerate `data/places.tsv` and `data/countries.tsv` |
| `just basemap` | Regenerate the web UI's offline world map |
| `just reset` | Delete `.dev/` |
| `just scale [N]` | Benchmark on a synthetic corpus ([Performance](performance.md)) |

Run `nix develop` for a shell with Rust, Bun, `just`, and all optional tools.
See [Installing](install.md) for packaging and release workflows.

## CI

Because GitHub macOS runners are scarce and frequently queue to timeout,
[`ci.yml`](../.github/workflows/ci.yml) and
[`nix.yml`](../.github/workflows/nix.yml) run on macOS selectively:

| Trigger | Linux | macOS |
|---------|-------|-------|
| Pull requests, pushes to `main` | Yes | No |
| Release tags (before publishing) | Yes | Yes |
| Weekly on `main` (Mondays) | Yes | Yes |
| Manual dispatch | Yes | Optional (default: yes) |

- Trigger manually: `gh workflow run ci.yml -f include-macos=true` (or `nix.yml`), adding `--ref <branch>` for a branch.
- Releases publish only after Linux and macOS checks pass (see [Making a release](install.md#making-a-release)).
- Locally on macOS, `just ci` covers tests and `nix build` covers the Nix package.

## Frontend

- Located in [`frontend/`](../frontend): React, TypeScript, Vite, and the [Astryx](https://github.com/meta/astryx) design system (conventions in [`frontend/AGENTS.md`](../frontend/AGENTS.md)).
- `build.rs` builds `frontend/dist` with Bun and embeds it in the Rust binary.
- The theme in `frontend/src/themes/castle` is compiled ahead of time from Astryx's neutral theme. After editing it or upgrading Astryx, run `bunx astryx theme build src/themes/castle/castleTheme.ts` in `frontend/` and commit the output (`astryx doctor` verifies it in `just ci`).
- `CASTLE_WEB_TOKEN` fixes the session token during development only.

## Docs website

- Published at [buntec.github.io/castle](https://buntec.github.io/castle/) from [`site/`](../site) using Astro Starlight and Bun.
- Renders `docs/*.md` directly in place with `docs/index.md` as the landing page: page titles come from `# ` headings, doc links become site URLs, and other repo links point to GitHub. Nothing is copied into `site/`.
- Sidebar groups are configured in `site/astro.config.ts`; unlisted docs appear under **More**.
- `just docs` hot-reloads page edits, but requires a restart to update the sidebar after adding or removing a doc.
- `just docs-build` (`site/scripts/check-site.ts`) fails on broken links or anchors (including inbound links from `README.md` and `skills/*/SKILL.md`), unserved relative images, or third-party asset requests. Astro telemetry is disabled.
- The Docs workflow builds and validates the site on every pull request and deploys to GitHub Pages on pushes to `main`.

## Place names

`scripts/places.py` downloads GeoNames data and regenerates `data/places.tsv`
and `data/countries.tsv`.

## World map

`scripts/basemap.py` downloads Natural Earth 1:50m country polygons (public
domain) and writes `frontend/src/map/world.json`, rounding outlines to 0.01°
(~1 km, ~550 KB embedded in the binary).

## Optional tools in tests

- Tests requiring `pdftotext`, `djvutxt`, `tesseract`, `ffmpeg`, or `ffprobe` are skipped locally if the tool is absent.
- On Linux with `CI` set, OCR and FFmpeg tests fail rather than skip because CI installs those tools.
- The HEIC preview test requires `ffmpeg` 8.1+ (7.1 for untiled HEIC); older versions assert that no preview is returned. macOS CI installs Homebrew's `ffmpeg` so the full test runs. Fixtures in `testdata/` are synthetic gradients converted with macOS `sips`.

## Performance

See [Performance](performance.md) for 100k/500k synthetic benchmarks and
instructions for running `just scale`.

## Store format fixture

- `testdata/store-v1` is a synthetic [Store format 1](store-format.md) store. `src/format_tests.rs` verifies reading, replaying, rebuilding, verifying, and byte-for-byte record encoding against it.
- Never modify `testdata/store-v1` to make a test pass: a failure indicates a format break that requires bumping `store::FORMAT`.
