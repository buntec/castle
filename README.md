# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A self-hosted, content-addressed archive for immutable personal files (photos,
videos, PDFs, scans, exported documents). Files are stored under their BLAKE3
hash and found through their metadata, not through a folder hierarchy.

**Status: early prototype.** The store format may still change.

## Usage

```sh
cargo install --path .

castle ingest --dry-run ~/Sync/Photos         # what would be stored, how much is duplicate
castle ingest ~/Sync/Photos ~/Sync/Archive    # copy into the store; originals are untouched
castle stats                                  # sources, stored blobs, duplication, metadata coverage

castle find 'lease AND 2019'                  # full-text (SQLite FTS5 syntax)
castle find --mime image/ --after 2019-06 --before 2019-07
castle find --near 38.72,-9.14 --radius 10    # photos taken within 10 km of Lisbon
castle find --path taxes                      # paths the content was ingested from
castle find --kind document 'Mietvertrag'     # kinds: image video audio document text archive other
castle find --kind document invoice --paths   # stored files, for piping
castle show 6d941b40                          # everything known about one blob

castle open 6d941b40                          # open with the default app
castle export 6d941b40 0a1f2e -o ~/Desktop    # copy out under the original names
castle find --after 2019-06 --before 2019-07 --limit 1000 --export ~/june-2019

castle remove 6d941b40                        # delete for good (asks first)
castle verify [--full]                        # store and index agree? --full re-hashes everything
castle reindex                                # rebuild the index from the store
```

Exported files get the name they were last ingested with (plus an extension
detected from the content if the name had none) and the original modification
time. Existing files are never overwritten: a different file with the same name
gets a numbered name, an identical one is reused. `castle open` exports into a
temporary folder and runs `open` (macOS) or `xdg-open`; set `CASTLE_OPENER` to
use something else.

Re-running `castle ingest` on the same folders skips files already ingested
with the same size and modification time. Once ingested, originals can be
deleted: the store has the content, and the index remembers where it came from.

The store is `~/.local/share/castle/store`; use `--store` or `CASTLE_STORE`
for another location. Copies are copy-on-write clones on APFS, Btrfs and XFS
when source and store are on the same volume.

## Store layout

```text
castle-store.json      marker; castle refuses to write into other directories
blobs/ab/cd/<blake3>   immutable, read-only files named by their content hash
log/<device>.jsonl     append-only records: ingest (source path, size, mtime), remove
index.sqlite           derived from blobs + log; `castle reindex` rebuilds it
```

Each file is copied to `tmp/`, synced, hashed again, made read-only and renamed
into `blobs/` before its log record is written. A crash can at worst leave a blob
without a log record, which `castle verify` reports.

`castle remove` logs a tombstone before deleting, so a rebuild does not bring the
content back, and ingesting the same content again is refused unless you pass
`--allow-removed`.

### Index

| table        | contents                                                        |
|--------------|-----------------------------------------------------------------|
| `blobs`      | one row per stored content: hash, size, sniffed MIME type, kind |
| `provenance` | every (device, path) a blob was ingested from, with size, mtime |
| `removed`    | tombstones of removed content                                   |
| `media`      | capture time (EXIF, else parsed from a filename), GPS, camera   |
| `text_fts`   | FTS5 over text, PDFs and DjVu (first 1 MiB of text per blob)    |

Text from PDFs and DjVu comes from `pdftotext` (poppler) and `djvutxt`
(djvulibre) when they are on `PATH`. Without them those files are stored and
indexed without text; install the tool and run `castle reindex`.

Skipped by default: `.stfolder`, `.stversions`, `.stignore`, `.DS_Store` and
Syncthing temp files. Add more with `--exclude NAME`.

## Development

Common tasks are in the [`justfile`](justfile). Run `just` to list them.
`just ci` runs the same checks as CI. `just try <dirs>` ingests into a
repo-local `.dev/store`, so experiments never touch your real store.

## Known gaps / next steps

- [ ] Tags and corrections as log records
- [ ] Replication: copy missing blobs and log records to a second store
- [ ] Video metadata (creation time, GPS) via `ffprobe`
- [ ] EXIF inside camera RAW files: untested (HEIC verified)
- [ ] Non-UTF-8 paths are currently stored lossily

## License

MIT. See [LICENSE](LICENSE).
