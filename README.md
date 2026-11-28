# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A self-hosted, content-addressed archive for immutable personal files (photos,
videos, PDFs, scans, exported documents). Files are identified by their BLAKE3
hash and found through their metadata, not through a folder hierarchy.

**Current stage: indexer prototype.** `castle index` reads files *in place*
(e.g. existing Syncthing folders) and builds a searchable SQLite index. Nothing
is copied or modified. The goal is to test whether metadata search can replace
folder navigation before committing to a blob store.

## Usage

```sh
cargo install --path .

castle index ~/Sync/Photos ~/Sync/Archive     # re-runs skip unchanged files (size + mtime)
castle stats                                  # files, unique blobs, duplication, EXIF coverage
castle dups --limit 10                        # where the duplicate bytes are

castle find 'lease AND 2019'                  # full-text (SQLite FTS5 syntax)
castle find --mime image/ --after 2019-06 --before 2019-07
castle find --near 38.72,-9.14 --radius 10    # photos taken within 10 km of Lisbon
castle find --path taxes                      # original path is still searchable
castle find --kind document 'Mietvertrag'     # kinds: image video audio document text archive other
castle find --mime application/pdf --paths | xargs -I{} open {}

castle show 6d941b40                          # everything known about one blob
```

The index lives at `~/.local/share/castle/index.sqlite`. Override it with
`--db` or `CASTLE_DB`. It is derived data: delete it and re-index at any time. After upgrading castle,
`castle index --rehash` re-extracts metadata for files that haven't changed.

## Index model

| table        | contents                                                        |
|--------------|-----------------------------------------------------------------|
| `blobs`      | one row per unique content: hash, size, sniffed MIME type, kind |
| `provenance` | every (device, path) where a blob was seen, with mtime          |
| `media`      | capture time (EXIF, else parsed from the filename), GPS, camera |
| `text_fts`   | FTS5 over text, PDFs and DjVu (first 1 MiB of text per blob)    |

Text from PDFs and DjVu comes from `pdftotext` (poppler) and `djvutxt`
(djvulibre) when they are on `PATH`. Without them those files are indexed
without text, and `castle index` says how many were affected.

Skipped by default: `.stfolder`, `.stversions`, `.stignore`, `.DS_Store` and
Syncthing temp files. Add more with `--exclude NAME`.

## Development

Common tasks are in the [`justfile`](justfile). Run `just` to list them.
`just ci` runs the same checks as CI. `just try <dirs>` indexes into a
repo-local `.dev/` database, so experiments never touch your real index.

## Known gaps / next steps

- [ ] Video metadata (creation time, GPS) via `ffprobe`
- [ ] EXIF inside camera RAW files: untested (HEIC verified)
- [ ] `castle prune`: remove provenance not seen by the last index run
- [ ] `castle ingest`: copy into `blobs/ab/cd/<hash>` and write an append-only claims log
- [ ] Tags and corrections as metadata claims
- [ ] Replication: sync missing hashes to a second store
- [ ] Non-UTF-8 paths are currently stored lossily

## License

MIT. See [LICENSE](LICENSE).
