# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Castle is a self-hosted, content-addressed archive for photos, videos, documents,
and other personal files. One binary includes the CLI and an embedded web UI.

**Status: early development.** The on-disk format is stable.
[Store format 1](https://buntec.github.io/castle/store-format/)

<https://github.com/user-attachments/assets/38f93d8d-cf26-4a72-8e0f-1c644aa25e36>

## Highlights

- **Search text and metadata.** Find words in documents and ebooks, comic
  summaries, and OCR text from scans and document photos. Filter by date, path,
  tag, or location, and find visually similar photos. Castle indexes EXIF
  (including camera RAW) and video metadata. [Formats and OCR](https://buntec.github.io/castle/metadata/)
- **Browse and manage files.** Use the web UI's list, thumbnail grid,
  map, or per-device folder tree with version history. Narrow results with the
  timeline, drag in files and folders, or tag, correct, OCR, and delete in bulk.
  Run the UI at login or access it remotely. [HTTPS over Tailscale](https://buntec.github.io/castle/web-ui/#over-tailscale)
- **Store one copy of each file.** Crash-safe ingest stores files read-only by
  their BLAKE3 hash and records their source paths in per-device logs. Rebuild
  the SQLite index with `castle reindex` and check every blob with `castle verify --full`.
- **Work offline.** Search and maps run locally with no telemetry. Previews stay
  in memory. `castle remove` deletes the file and its index entries from the store.
- **Export, replicate, and back up.** Recreate an ingested folder as a directory,
  `.zip`, or `.tar.gz`, with filters and earlier versions. Copy missing content
  to another store locally or over SSH, and back up or restore with restic.
- **Automate with the CLI.** Query commands support `--json` for scripts.
  Coding agents can search and manage the archive with the Castle skill.
  Install it with `npx skills add buntec/castle`. [Agent skill](https://buntec.github.io/castle/agent-skill/)

## Install

- **Release binaries** (macOS, static Linux):
  [GitHub Releases](https://github.com/buntec/castle/releases)
- **Homebrew:** `brew install buntec/tap/castle`
- **Nix:** `nix profile add github:buntec/castle`, or
  `nix run github:buntec/castle -- --help`
  ([Home Manager module](https://buntec.github.io/castle/install/#home-manager))
- **From a checkout** (Rust + [Bun](https://bun.sh)):
  `cargo install --path . --locked`

Optional tools (`poppler`, `djvulibre`, `ffmpeg`, `tesseract`, `libarchive`,
`restic`) add PDF and DjVu text extraction, video metadata, video and HEIC
previews, OCR, CBR metadata, and backups. [Installing](https://buntec.github.io/castle/install/)

## Usage

```sh
castle ingest --dry-run ~/Pictures         # preview what would be stored
castle ingest ~/Pictures ~/Documents/scans # archive copies of both folders
castle stats

castle find 'lease AND 2019'               # full-text search (SQLite FTS5)
castle find --kind image --after 2019-06 --before 2019-07
castle find --near 'Paris, Texas'          # offline place lookup
castle find --path-glob '*/2019/*.pdf'     # match source paths
castle show 6d941b40                       # file details and a text excerpt

castle dups --similar                      # visually similar photos
castle find --near Lisbon --after 2019 --before 2020 --hashes | castle tag 'Lisbon 2019' -
castle correct 6d941b40 --taken '2019-06-14 12:30' --location Lisbon
castle find --mime application/pdf --no-text --hashes | castle ocr -

castle open 6d941b40                       # open in the default app
castle find --tag 'Lisbon 2019' --export ~/Desktop/lisbon
castle export --folder laptop:/home/sam/taxes -o taxes.zip

castle serve                               # add --tailscale for tailnet HTTPS
castle service install                     # run the web UI at login

castle replicate user@nas:castle           # replicate over SSH (or give a local path)
castle backup                              # snapshot the store with restic
castle verify --full                       # verify log, index, and blob hashes
```

- The store defaults to `~/.local/share/castle/store`. Set it with `--store`,
  `CASTLE_STORE`, or the [config file](https://buntec.github.io/castle/config/).
- Re-ingesting skips unchanged files. `ingest` exits non-zero if any file fails.
- Tags and corrections survive `reindex` and travel with replicas and backups.
  Exports preserve existing files at the destination.

## Documentation

Read the guides at **[buntec.github.io/castle](https://buntec.github.io/castle/)**.

- [Installing](https://buntec.github.io/castle/install/) &middot; [Commands](https://buntec.github.io/castle/commands/) &middot; [Config](https://buntec.github.io/castle/config/) &middot; [Web UI](https://buntec.github.io/castle/web-ui/) &middot; [Metadata & OCR](https://buntec.github.io/castle/metadata/)
- [Store](https://buntec.github.io/castle/store/) &middot; [Store format 1](https://buntec.github.io/castle/store-format/) &middot; [Backups](https://buntec.github.io/castle/backups/) &middot; [Agent skill](https://buntec.github.io/castle/agent-skill/) &middot; [Performance](https://buntec.github.io/castle/performance/) &middot; [Development](https://buntec.github.io/castle/development/)

## License

Castle is licensed under the [MIT License](LICENSE).
Place names come from [GeoNames](https://www.geonames.org/) ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)).
The world map comes from [Natural Earth](https://www.naturalearthdata.com/) (public domain).
