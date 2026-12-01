# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A self-hosted, content-addressed archive for immutable personal files: photos,
videos, PDFs, scans, exported documents. Files are stored under their BLAKE3
hash and found by their metadata, not by folder.

**Status: early.** The [store format](docs/store-format.md) is stable: later
castles read it.

## Install

- Binaries for macOS and Linux (static): [releases](https://github.com/buntec/castle/releases)
- Homebrew: `brew install buntec/tap/castle`
- Nix: `nix profile add github:buntec/castle`, or try `nix run github:buntec/castle -- --help`; also a [Home Manager module](docs/install.md#home-manager)
- From a checkout, with Rust and [Bun](https://bun.sh): `cargo install --path . --locked`

Optional tools add text of PDFs and DjVu, video metadata, video and HEIC
previews, and OCR: poppler, djvulibre, ffmpeg, tesseract.
See [Installing](docs/install.md).

## Usage

```sh
castle ingest --dry-run ~/Pictures          # what would be stored, how much is duplicate
castle ingest ~/Pictures ~/Documents/scans  # copy into the store; originals are untouched
castle stats                                # sources, blobs, duplication, metadata coverage

castle find 'lease AND 2019'                # full text (SQLite FTS5 syntax)
castle find --kind image --after 2019-06 --before 2019-07
castle find --near 'Paris, Texas'           # a place or LAT,LON; within 5 km or --radius
castle find --mime application/pdf --no-text  # PDFs without text: usually scans
castle show 6d941b40                        # everything known about one blob

castle dups                                 # same content from several paths
castle dups --similar                       # photos that look alike: resized, re-encoded

castle find --near Lisbon --after 2019 --before 2020 --hashes | castle tag 'Lisbon 2019' -
castle find --tag 'lisbon 2019'             # tags ignore case; `tags` lists them
castle correct 6d941b40 --taken '2019-06-14 12:30' --location Lisbon
castle find --mime application/pdf --no-text --hashes | castle ocr -   # OCR scans

castle open 6d941b40                        # open with the default app
castle find --tag 'lisbon 2019' --export ~/Desktop/lisbon
castle export --folder laptop:/home/sam/taxes -o taxes.zip   # a folder's tree, as ingested

castle serve                                # web UI: search, previews, map, timeline, bulk tagging
castle service install                      # keep it running, from login on (launchd, systemd)

castle replicate /Volumes/Backup/castle     # copy what a second store lacks
castle replicate user@nas:castle            # the same over SSH
castle remove 6d941b40                      # delete for good (asks first)
castle verify --full                        # check log, store, index; re-hash blobs
```

Good to know:

- The store lives in `~/.local/share/castle/store` (`--store`, `CASTLE_STORE`
  or the [config file](docs/config.md)).
- Re-ingesting skips unchanged files. `ingest` exits non-zero if any file
  failed, so scripts can gate deleting originals on it.
- `find` shows 50 results (`--limit`); `--export`, `--paths`, `--hashes` give all.
- Tags and corrections are log records: they survive `reindex` and replicate.
- Exports never overwrite: name clashes get a numbered name.

## Docs

Also on the web: [buntec.github.io/castle](https://buntec.github.io/castle/).

- [Installing](docs/install.md): binaries, Homebrew, Nix, from source, optional tools
- [Commands](docs/commands.md): ingest, find, tags, corrections, export,
  [`--near`](docs/commands.md#--near), [replicate over SSH](docs/commands.md#to-another-machine)
- [Config file](docs/config.md): `~/.config/castle/config.toml`, `castle config`
- [Metadata and OCR](docs/metadata.md): what gets indexed,
  [similar photos](docs/metadata.md#similar-photos)
- [Web UI](docs/web-ui.md): `castle serve`, the [map](docs/web-ui.md#map),
  [timeline](docs/web-ui.md#timeline),
  [bulk changes](docs/web-ui.md#changing-many-files-at-once),
  [over Tailscale](docs/web-ui.md#over-tailscale), security
- [Store](docs/store.md): layout, crash safety, log, index, verify, remove;
  the frozen [format 1](docs/store-format.md)
- [Backups](docs/backups.md): restic, a second store, `castle locked`
- [Agent skill](docs/agent-skill.md): let a coding agent use castle: `npx skills add buntec/castle`
- [Development](docs/development.md): building, testing, the frontend,
  [done so far](docs/development.md#done-so-far)

## License

MIT, see [LICENSE](LICENSE).

- Place names in `data/` are from [GeoNames](https://www.geonames.org/)
  ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), filtered by
  `scripts/places.py`.
- The web UI's world map is from [Natural Earth](https://www.naturalearthdata.com/)
  (public domain), simplified by `scripts/basemap.py`.
