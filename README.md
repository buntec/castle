# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Castle is a self-hosted archive for photos, videos, documents, and other files.
It copies files into the archive and leaves the originals untouched.

Castle uses BLAKE3 hashes to identify files by their contents. If the same
photo turns up in three folders, Castle stores it once and remembers all three
paths. If you edit the photo and import it again, Castle keeps both versions.

One binary includes the CLI and web UI. Search and maps work offline.
Castle sends no telemetry.

<https://github.com/user-attachments/assets/38f93d8d-cf26-4a72-8e0f-1c644aa25e36>

## Install

Download a [macOS or Linux binary](https://github.com/buntec/castle/releases)
or use one of these commands.

| Method | Command |
| --- | --- |
| Homebrew | `brew install buntec/tap/castle` |
| Nix | `nix profile add github:buntec/castle` |
| From a checkout with Rust and [Bun](https://bun.sh) | `cargo install --path . --locked` |

See the [installation guide](https://buntec.github.io/castle/install/) for
Home Manager and optional tools for PDF text extraction, OCR, video previews,
and backups.

## First import

Castle stores files in `~/.local/share/castle/store` by default. To choose
another location, set `CASTLE_STORE` before importing, use `--store` on each
command, or edit the [config file](https://buntec.github.io/castle/config/).

Replace `~/Pictures` with a folder of your choice. The dry run shows how
much data Castle would add.

```sh
castle ingest --dry-run ~/Pictures
castle ingest ~/Pictures
castle serve
```

`castle serve` opens the [web UI](https://buntec.github.io/castle/web-ui/)
in your browser. Browse the original folder tree, see where you took photos
on a map, drag in more files or
[scan documents](https://buntec.github.io/castle/web-ui/#scanning-pages)
with a webcam or phone. You can also
[run it at login](https://buntec.github.io/castle/web-ui/#in-the-background)
or [connect over Tailscale](https://buntec.github.io/castle/web-ui/#over-tailscale).

## Search and export

Search inside documents and ebooks, or use
[OCR to search scans](https://buntec.github.io/castle/metadata/).
Combine search terms with filters for date, location, path, or tag.

```sh
castle find 'lease AND 2019'
castle find --path-glob '*/2019/*.pdf'
castle dups --similar                  # visually similar photos
```

Add `--export` to copy the matches to a folder. This example saves photos
taken near Lisbon in 2019.

```sh
castle find --kind image --near Lisbon --after 2019 --before 2020 --export ~/Desktop/lisbon
```

You can also export a whole folder to a directory, `.zip`, or `.tar.gz`,
including earlier versions. See the [command reference](https://buntec.github.io/castle/commands/)
for folder exports, tagging, metadata corrections, and JSON output.

## Storage and backups

Castle stores each file read-only under its BLAKE3 hash. Per-device logs
record paths, tags, and corrections. The [on-disk format](https://buntec.github.io/castle/store-format/)
is stable. You can rebuild the [SQLite index](https://buntec.github.io/castle/store/)
from the files and logs with `castle reindex`.

- `castle verify --full` checks the logs, index, and every file's hash.
- `castle replicate` copies missing content to another store locally or over SSH.
- `castle backup` and `castle restore` use [restic](https://buntec.github.io/castle/backups/).

[Documentation](https://buntec.github.io/castle/) · [Agent skill](https://buntec.github.io/castle/agent-skill/) · [Performance](https://buntec.github.io/castle/performance/) · [Development](https://buntec.github.io/castle/development/)

## License

Castle is licensed under the [MIT License](LICENSE).
Place names come from [GeoNames](https://www.geonames.org/) ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)).
The world map comes from [Natural Earth](https://www.naturalearthdata.com/) (public domain).
