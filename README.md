# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A self-hosted, content-addressed archive for immutable personal files: photos,
videos, PDFs, scans, exported documents. Files are stored under their BLAKE3
hash and found by their metadata, not by folder.

**Status: early prototype.** The store format may still change.

## Install

Needs Rust and [Bun](https://bun.sh) (builds the embedded web UI).

```sh
cargo install --path . --locked
```

Optional tools, used when on `PATH` (run `castle reindex` after installing one,
`--ocr` for OCR):

| tool                     | for                             |
|--------------------------|---------------------------------|
| `pdftotext` (poppler)    | text of PDFs                    |
| `djvutxt` (djvulibre)    | text of DjVu files              |
| `ffprobe` (ffmpeg)       | capture time, GPS, camera of videos |
| `ffmpeg` (8.1+ for HEIC) | web UI previews of videos and HEIC |
| poppler + `tesseract`    | OCR of scanned PDFs (`--ocr`)   |

## Usage

```sh
castle ingest --dry-run ~/Sync/Photos         # what would be stored, how much is duplicate
castle ingest ~/Sync/Photos ~/Sync/Archive    # copy into the store; originals are untouched
castle stats                                  # sources, blobs, duplication, metadata coverage

castle find 'lease AND 2019'                  # full-text (SQLite FTS5 syntax)
castle find --mime image/ --after 2019-06 --before 2019-07
castle find --near 38.72,-9.14 --radius 10    # files located within 10 km
castle find --near 'Paris, Texas'             # or near a city or town (5 km default)
castle find --path taxes                      # by source path
castle find --kind document 'Mietvertrag'     # image video audio document text archive other
castle find --kind document invoice --paths   # stored file paths, for piping
castle find --mime application/pdf --no-text  # PDFs without text: usually scans
castle show 6d941b40                          # everything known about one blob

castle tag 'Lisbon 2019' 6d941b40 0a1f2e
castle find --near Lisbon --after 2019-06 --before 2019-07 --hashes | castle tag 'Lisbon 2019' -
castle untag 'Lisbon 2019' 0a1f2e
castle tags                                   # every tag and its count
castle find --tag 'lisbon 2019' --kind image  # repeat --tag to require several
castle correct 6d941b40 --taken '2019-06-14 12:30' --location Lisbon
castle correct 6d941b40 --reset taken         # back to the file's own metadata

castle open 6d941b40                          # open with the default app
castle export 6d941b40 0a1f2e -o ~/Desktop    # copy out under the original names
castle find --after 2019-06 --before 2019-07 --export ~/june-2019

castle serve                                  # web UI on localhost

castle replicate /Volumes/Backup/castle       # copy what a second store lacks into it
castle remove 6d941b40                        # delete for good (asks first)
castle verify [--full]                        # check log, store and index; --full re-hashes
castle reindex [--ocr]                        # rebuild the index from the store
```

Good to know:

- The store lives in `~/.local/share/castle/store` (`--store` or `CASTLE_STORE` to change).
- Re-ingesting skips unchanged files. `ingest` exits non-zero if any file failed,
  so scripts can gate deleting originals on it.
- `find` shows 50 results by default (`--limit`); `--export`, `--paths`, `--hashes` give all.
- Exports never overwrite: name clashes get a numbered name.

## Docs

- [Commands](docs/commands.md): ingest, find, `--near`, tags, corrections, export, replicate
- [Metadata and OCR](docs/metadata.md): what gets indexed and how
- [Web UI](docs/web-ui.md): `castle serve` and its security model
- [Store](docs/store.md): layout, crash safety, log, index, verify, remove
- [Backups](docs/backups.md): backing up and restoring with restic
- [Development](docs/development.md): building, testing, the frontend

## Known gaps / next steps

- [x] Tags and corrections as log records
- [x] Replication: copy missing blobs and log records to a second store
- [x] `castle remove` leaves no source paths in the log
- [x] EXIF inside camera RAW files (CR2, CR3, NEF, ARW, DNG, ORF, RW2, RAF, …)
- [x] Non-UTF-8 paths are kept exactly
- [x] Web UI: previews of HEIC and RAW photos and of videos

## License

MIT. See [LICENSE](LICENSE).

Place names in `data/` are from [GeoNames](https://www.geonames.org/) ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)),
filtered by `scripts/places.py`. The web UI's world map is from [Natural Earth](https://www.naturalearthdata.com/)
(public domain), simplified by `scripts/basemap.py`.
