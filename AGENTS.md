# AGENTS.md

Guidance for AI coding agents working on castle. Human docs are in
[README.md](README.md) and [docs/](docs).

## Checks

- Run `just ci` before declaring work done. It matches CI: `cargo fmt --check`,
  `cargo clippy --all-targets --locked -- -D warnings`, frontend checks, the
  docs website build (`just docs-build`), tests.
- CI's clippy (latest stable) can be stricter than a local toolchain. Check CI
  after pushing.
- CI on pull requests and `main` is Linux only. macOS runs for release tags,
  weekly and on request ([development](docs/development.md#ci)); otherwise
  `just ci` on a Mac covers the tests (not the Nix build).
- Never run castle against the real store (`~/.local/share/castle/store`).
  Use `just run`, `just try` or `--store` with a temp directory.

## Privacy

- Never commit the user's personal files (photos, documents, store contents,
  test data taken from them) to the repo.
- Never mention them in commits, PRs, issues, code comments, docs or test
  names: no file names, folder names, paths or contents. Use made-up examples.

## Source map

| file                | role                                                    |
|---------------------|---------------------------------------------------------|
| `src/main.rs`       | CLI, locking per command                                |
| `src/skill.rs`      | embedded agent guide and `skill install/show/remove` |
| `src/config.rs`     | the user's config file, `castle config`                 |
| `src/store.rs`      | on-disk layout, permissions, lock                       |
| `src/fsync.rs`      | durable syncs; on macOS, threads share a full flush     |
| `src/log.rs`        | per-device log, the source of truth; `remove` scrubs it |
| `src/ingest.rs`     | `ingest`                                                |
| `src/dataless.rs`   | macOS: download iCloud-only files on read; their errors |
| `src/maintenance.rs`| `remove`, `reindex`, `verify`, log replay               |
| `src/annotate.rs`   | tags and corrections (log records)                      |
| `src/db.rs`         | SQLite index: derived, rebuilt from blobs + log         |
| `src/source_path.rs`| source paths as text and exact bytes (non-UTF-8)        |
| `src/format_tests.rs`| store format 1 against the `testdata/store-v1` fixture |
| `src/query.rs`      | `find`, `show`, `stats`, `dups`                         |
| `src/folders.rs`    | the web UI's Folders view: paths as a tree, selections  |
| `src/mount.rs`      | `mount`: Linux FUSE and macOS NFS sessions, signals and mount point checks |
| `src/mount/tree.rs` | snapshot by device and source path or by tag, names and inode numbers |
| `src/mount/refresh.rs` | detect store changes, swap trees and invalidate kernel caches |
| `src/mount/filesystem.rs` | read-only FUSE operations over the snapshot and blobs |
| `src/replicate.rs`  | `replicate`: copy what a second store lacks             |
| `src/remote.rs`     | `replicate HOST:PATH`: over SSH, stdio protocol         |
| `src/backup.rs`     | `backup`, `restore` with restic; `locked`               |
| `src/extract.rs`    | type sniffing, metadata, text: a pure function of bytes |
| `src/audio.rs`      | audio tags and duration via lofty |
| `src/audio/limits.rs`  | audio tag count and size checks before parsing |
| `src/raw.rs`        | camera RAW types and where their EXIF is                |
| `src/epub.rs`       | EPUB text (spine order) and Dublin Core metadata        |
| `src/mobi.rs`       | MOBI/AZW/AZW3 (PalmDB): text records, EXTH metadata     |
| `src/fb2.rs`        | FictionBook (FB2, `.fb2.zip`): sniffing, text, metadata |
| `src/comic.rs`      | comics (CBZ, CBR): told by `ComicInfo.xml`, its metadata |
| `src/rar.rs`        | RAR 4/5 entry names from headers, for CBR detection     |
| `src/books.rs`      | `DocMeta`, `Book`: a document's own metadata; ISBNs, dates |
| `src/office.rs`     | DOCX/XLSX/PPTX, OpenDocument: types, text, metadata     |
| `src/zipread.rs`    | reading zip entries, with inflate caps (zip bombs)      |
| `src/xml.rs`        | lenient XHTML-to-text, small XML element trees          |
| `src/phash.rs`      | perceptual hashes of photos, grouping similar ones      |
| `src/video.rs`      | video metadata via `ffprobe`                            |
| `src/ocr.rs`        | OCR via `pdftoppm` + `tesseract`                        |
| `src/ocr/searchable.rs` | searchable PDF export with invisible Tesseract text layers |
| `src/ocr_jobs.rs`   | `castle ocr`, `serve`'s OCR jobs: keep results          |
| `src/tools.rs`      | external tool invocation                                |
| `src/places.rs`     | offline gazetteer for `--near`                          |
| `src/export.rs`     | `export`, `open`                                        |
| `src/folder_export.rs`| `export --folder`: a folder's tree, to a dir or archive |
| `src/archive.rs`    | zip / tar.gz writer, streaming to any `Write`           |
| `src/web.rs`        | `serve`                                                 |
| `src/web_ingest.rs` | `serve`'s *Add files*: uploads into the store           |
| `src/service.rs`    | `service`: `serve` under launchd / systemd              |
| `src/secret.rs`     | kept secrets (tailnet token, service session): reload |
| `src/tailscale.rs`  | `serve --tailscale`: route, one-time codes, login token |
| `src/thumb.rs`      | in-memory photo previews                                |
| `src/progress.rs`   | progress bars on stderr, `say!`                         |
| `src/test_script.rs`| tests: write scripts they run (no ETXTBSY)             |
| `frontend/`         | web UI; follow [`frontend/AGENTS.md`](frontend/AGENTS.md) |
| `scripts/readme-video/` | made-up samples for `just seed`, `just dev` and the README demo (`just readme-video`) |
| `site/`             | docs website (Astro Starlight), rendered from `docs/`  |
| `assets/`           | logo, devicons.io format: colour, dark-background and `currentColor` SVGs; favicons in `frontend/public/`, `site/public/` |
| `skills/castle/`   | agent skill for users' agents; `tests/skill.rs` checks its flags |

## Invariants

- Blobs and the log are the source of truth. The index is derived: change its
  schema freely, `reindex` rebuilds it. Bump `SCHEMA_VERSION` in `src/db.rs`
  so existing indexes get rebuilt.
- Anything users say about content (tags, corrections) goes in the log, never
  only in the index.
- Extraction must be deterministic from the bytes (plus kept OCR text), so
  `reindex` reproduces it exactly.
- Nothing derived from file content is cached on disk outside the store
  (previews, browser caches), so `remove` leaves no copies. Files the user
  exports or opens are the only exception.
- Writes follow: copy, make read-only, sync, hash, link, then log + sync, then index.
  Read [docs/store.md](docs/store.md) before changing this.
- The store format is frozen as format 1 ([docs/store-format.md](docs/store-format.md)).
  Any change to the layout, the marker or log records (a new op, field or
  value form) is a new format: bump `store::FORMAT`, update the spec, add a
  fixture. Never edit `testdata/store-v1` or loosen its tests to make a change pass.
- A new store format must be refused by older castle versions, not misread.
- Config ([docs/config.md](docs/config.md)) may only change what castle does
  and where, never how existing bytes are interpreted: nothing in it may change
  what `reindex` derives from the blobs and the log (no knobs for text limits,
  hashing or extraction). OCR languages are fine: OCR text is kept in the store.
- `replicate-receive` (the remote end of `replicate HOST:PATH`) reads no config.

## Output

- Print to stderr with `say!`, not `eprintln!` or `eprint!`: it prints above
  a progress bar (`src/progress.rs`) instead of garbling it. Print whole
  lines; only prompts that wait for input, with no bar running, use `eprint!`.
- Create a `Progress` before starting threads that may print, and drop it
  after joining them.

## Docs

- Keep the README under 100 lines. Details go in `docs/`.
- Prefer short bullets and tables over long paragraphs.
- Update the matching doc in `docs/` when behavior changes.
- `docs/` is the only source of the website (`docs/index.md` is the landing
  page). `site/` only renders `docs/` (title from the `# ` heading, links
  rewritten at build time): never copy docs into it or add frontmatter to them.
  New docs appear under "More" unless `site/astro.config.ts` puts them in a
  group.
- Links between docs are relative (`store.md#reindex`); `just docs-build`
  fails on a broken link or anchor.
