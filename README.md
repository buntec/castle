# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Castle is a content-addressed store (CAS) for archiving personal files: photos,
videos, PDFs, and other documents. Files are stored read-only under the BLAKE3
hash of their contents alongside an append-only log, and indexed in SQLite with
source paths, ingestion times, EXIF and video metadata, full text, and tags.

Castle ships as a single binary with both a CLI and an embedded web UI for
searching, browsing, tagging, and exporting. Any ingested folder can be exported
back to its original hierarchy, with optional filters and earlier versions.

**Status: early.** [Store format 1](https://buntec.github.io/castle/store-format/)
is stable. **Docs:** [buntec.github.io/castle](https://buntec.github.io/castle/).

<https://github.com/user-attachments/assets/78d13c4c-99a1-4e46-8f5d-4b7e4fc1525f>

## Install

- **Release binaries** (macOS, static Linux):
  [GitHub Releases](https://github.com/buntec/castle/releases)
- **Homebrew:** `brew install buntec/tap/castle`
- **Nix:** `nix profile add github:buntec/castle`, or
  `nix run github:buntec/castle -- --help`
  ([Home Manager module](https://buntec.github.io/castle/install/#home-manager))
- **From source** (Rust + [Bun](https://bun.sh)):
  `cargo install --path . --locked`

Optional tools (`poppler`, `djvulibre`, `ffmpeg`, `tesseract`) add PDF/DjVu text
extraction, video metadata, video/HEIC previews, and OCR. See
[Installing](https://buntec.github.io/castle/install/).

## Usage

```sh
castle ingest --dry-run ~/Pictures          # preview what would be stored
castle ingest ~/Pictures ~/Documents/scans  # copy into store; originals untouched
castle stats

castle find 'lease AND 2019'                # full-text search (SQLite FTS5)
castle find --kind image --after 2019-06 --before 2019-07
castle find --near 'Paris, Texas'           # offline place lookup or LAT,LON
castle find --mime application/pdf --no-text  # scanned PDFs without text
castle show 6d941b40                        # details for a blob

castle dups                                 # identical content from multiple paths
castle dups --similar                       # visually similar photos

castle find --near Lisbon --after 2019 --before 2020 --hashes | castle tag 'Lisbon 2019' -
castle find --tag 'lisbon 2019'             # tags ignore case; `castle tags` lists them
castle correct 6d941b40 --taken '2019-06-14 12:30' --location Lisbon
castle find --mime application/pdf --no-text --hashes | castle ocr -

castle open 6d941b40                        # open in the default app
castle find --tag 'lisbon 2019' --export ~/Desktop/lisbon
castle export --folder laptop:/home/sam/taxes -o taxes.zip

castle serve                                # start the web UI
castle service install                      # run the web UI at login (launchd, systemd)

castle replicate /Volumes/Backup/castle     # copy what a second store lacks
castle replicate user@nas:castle            # the same over SSH
castle backup                               # snapshot with restic (castle restore)
castle remove 6d941b40                      # permanently delete (asks first)
castle verify --full                        # verify log, index, and blob hashes
```

- Store path defaults to `~/.local/share/castle/store` (`--store`,
  `CASTLE_STORE`, or [config](https://buntec.github.io/castle/config/)).
- Re-ingesting skips unchanged files. `ingest` exits non-zero if any file fails,
  so scripts can gate deleting originals on its exit status.
- `find` prints 50 results (`--limit`); `--export`, `--paths`, `--hashes`, and
  `--json` return all matches.
- Tags and corrections are log records (they survive `reindex` and replicate).
  Exports never overwrite existing files.

## Documentation

See **[buntec.github.io/castle](https://buntec.github.io/castle/)**:

- [Installing](https://buntec.github.io/castle/install/) &middot; [Commands](https://buntec.github.io/castle/commands/) &middot; [Config](https://buntec.github.io/castle/config/) &middot; [Web UI](https://buntec.github.io/castle/web-ui/) &middot; [Metadata & OCR](https://buntec.github.io/castle/metadata/)
- [Store](https://buntec.github.io/castle/store/) &middot; [Store format 1](https://buntec.github.io/castle/store-format/) &middot; [Backups](https://buntec.github.io/castle/backups/) &middot; [Agent skill](https://buntec.github.io/castle/agent-skill/) &middot; [Development](https://buntec.github.io/castle/development/)

## License

MIT, see [LICENSE](LICENSE).

- Place names in `data/` are from [GeoNames](https://www.geonames.org/)
  ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), filtered by
  `scripts/places.py`.
- The web UI's world map is from [Natural Earth](https://www.naturalearthdata.com/)
  (public domain), simplified by `scripts/basemap.py`.
