# castle

A content-addressed store for archiving personal files: photos, videos, PDFs,
and documents. Single binary with a CLI, an embedded web UI, and a SQLite
metadata index.

[Store format 1](store-format.md) is stable.

## How it works

- **Content-addressed storage.** Files are stored read-only under their BLAKE3
  hash, so duplicates are stored once. Blobs and an append-only per-device log
  are the source of truth.
- **Derived SQLite index.** Stores source paths, ingestion times, EXIF and video
  metadata, full text (plain text, PDF, DjVu, EPUB, MOBI, FB2, Office, OCR), book, comic and document metadata,
  perceptual hashes for similar photos, and user tags and corrections. Rebuilt anytime with
  `castle reindex`.
- **Single binary.** Ships both the CLI and `castle serve`, an embedded web UI
  with previews, an offline map, a timeline, a folder tree, and bulk editing.
  Optional external tools add PDF/DjVu text extraction, video metadata and
  previews, HEIC previews, and OCR.
- **Folder exports.** Export matching files or recreate any ingested folder
  hierarchy (optionally with filters and earlier versions) to a directory,
  `.zip`, or `.tar.gz`.
- **Replication and backups.** Copy what another store lacks (locally or over
  SSH) with `castle replicate`, or back up with restic (`castle backup`,
  `castle restore`).

## Quick tour

```sh
castle ingest --dry-run ~/Pictures
castle ingest ~/Pictures ~/Documents/scans
castle stats

castle find 'lease AND 2019'
castle find --kind image --after 2019-06 --before 2019-07
castle find --near 'Paris, Texas'
castle dups --similar

castle find --near Lisbon --after 2019 --before 2020 --hashes | castle tag 'Lisbon 2019' -
castle correct 6d941b40 --taken '2019-06-14 12:30' --location Lisbon
castle find --mime application/pdf --no-text --hashes | castle ocr -

castle export --folder laptop:/home/sam/taxes -o taxes.zip
castle serve
castle replicate user@nas:castle
```

## Guides

| Page | Covers |
|------|--------|
| [Installing](install.md) | Release binaries, Homebrew, Nix / Home Manager, from source, optional tools |
| [Commands](commands.md) | CLI reference, `--near`, JSON output, folder exports, SSH replication |
| [Scan documents](web-ui.md#scanning-pages) | Webcam, standalone phone or paired camera, batch filing and searchable PDFs |
| [Web UI](web-ui.md) | `castle serve`, map, timeline, folders, bulk edits, background service, Tailscale |
| [Metadata and OCR](metadata.md) | Indexed formats, camera RAW EXIF, perceptual hashing, OCR |
| [Config file](config.md) | `~/.config/castle/config.toml` and `castle config` |
| [Backups](backups.md) | `castle backup` and `restore` with restic, other tools, replicas, log recovery |
| [Store](store.md) | On-disk layout, crash safety, log replay, `verify`, `remove`, replication |
| [Store format 1](store-format.md) | Formal specification of the on-disk format |
| [Agent skill](agent-skill.md) | Using Castle from coding agents (`npx skills add buntec/castle`) |
| [Development](development.md) | Building, testing, CI, frontend, docs website |
