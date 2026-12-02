# Commands

See the [quick tour](index.md#quick-tour) for common workflows, and run
`castle <command> --help` for every flag. `reindex` and `verify` are documented
in [Store](store.md#reindex).

## Progress

- `ingest`, `reindex`, `replicate`, `ocr`, and `verify --full` draw a progress bar on stderr when attached to a terminal.
- When stderr is piped or redirected, no bar is drawn: `ingest` prints a progress count every 500 files, `reindex` prints start and summary lines, and `verify` prints only its report.

## Store location

Set with `--store`, `CASTLE_STORE`, or `store` in the [config file](config.md).
Defaults to `$XDG_DATA_HOME/castle/store`, or `~/.local/share/castle/store` when
`XDG_DATA_HOME` is unset or relative (per the XDG specification).

## config

- `castle config` (or `config show`): prints each effective setting, its source, and the active config file path.
- `castle config init`: writes a commented example config file; never overwrites an existing file.
- See [Config file](config.md) for all options.

## ingest

- Copies files into the store without touching originals. On APFS, Btrfs, and XFS, same-volume copies use copy-on-write clones.
- Skips a file only when the same device and path were previously ingested with the exact same size and nanosecond mtime, and the blob is still present in the store. Everything else is re-hashed. Pass `--rehash` to hash all files unconditionally.
- Exits non-zero if any file fails, while keeping successfully stored files—safe for scripts that gate deleting originals on exit status.
- Once ingested, originals can be deleted; the store retains the content and the log records provenance.
- Skips `.stfolder`, `.stversions`, `.stignore`, `.DS_Store`, and Syncthing temp files by default. Add more patterns with `--exclude NAME`.
- `--ocr` runs OCR on newly ingested scans (see [OCR](metadata.md#ocr)). Enable by default with `ocr.on_ingest` in the [config file](config.md), or disable for one run with `--no-ocr`.
- Previously removed content is refused unless `--allow-removed` is passed.
- `--device NAME` records provenance under `NAME` instead of the hostname (must be non-empty). Other commands always log under the hostname.
- Non-UTF-8 source paths are preserved byte for byte (see [Source paths](store.md#source-paths)) and displayed with invalid bytes escaped as `\xNN`.

## find

All filters combine with logical AND:

| Filter | Matches |
|--------|---------|
| `TEXT` | Full text using [SQLite FTS5 syntax](https://sqlite.org/fts5.html#full_text_query_syntax): `lease AND 2019`, `"exact phrase"` |
| `--path S` | Source path containing `S` (literal substring, case-insensitive) |
| `--kind K` | `image`, `video`, `audio`, `document`, `text`, `archive`, `other` |
| `--mime P` | MIME type prefix: `image/`, `application/pdf` |
| `--no-text` | Files with no indexed text (e.g. scans) |
| `--after` / `--before` | Capture time as an ISO prefix: `2019`, `2019-06`, `2019-06-01` |
| `--tag T` | Files carrying tag `T` (repeatable; must match all) |
| `--near P` / `--radius KM` | Files within `KM` (default 5) of a place name or `LAT,LON` |

Output formats: table (default), `--paths` (blob paths in the store), `--hashes`
(full hashes for piping into `castle tag`/`untag`/`ocr`), `--json`
([JSON output](#json-output)), or `--export DIR`.

- Table output is limited to 50 results (configurable via `find.limit` in the [config file](config.md)) unless `--limit` is passed. `--export`, `--paths`, `--hashes`, and `--json` return all matches unless `--limit` is given.
- For `--after` and `--before`, imprecise capture times (year or month only) span that full period and match if they overlap the requested range.
- `--sort taken|name|size|type|added` (default `taken`); `--desc` reverses the order. `added` is when the content was first ingested (since its last `remove`).

### --near

Accepts `LAT,LON` coordinates or a city/town name.

- Place names are resolved against an offline gazetteer of ~34,000 places built into the binary (GeoNames places with 15,000+ population, plus capitals and city districts). No network requests are made.
- Matching ignores case, accents, and hyphens, and supports localized names and non-Latin scripts (`München`, `Lisboa`, `東京`).
- Unqualified names pick the most populous place with that primary name, falling back to alternate names.
- Disambiguate with comma-separated region or country qualifiers: `Paris, Texas`, `Paris, TX`, `Paris, US`.
- Ambiguous qualifiers return an error (e.g. `Richmond, CA` could be Canada or California); specify both (`Richmond, CA, US`) or spell it out.
- Standalone countries and regions are not valid places unless a city shares the name (e.g. `Singapore`).
- `find` prints the resolved place; the web UI displays it above the results.

## tag, untag, tags

- Tags are labels up to 100 characters long without commas.
- Matching is case-insensitive under Unicode case folding (`Straße` = `STRASSE`). Adding an existing tag reuses its stored casing.
- Pass `-` to read hashes from stdin.

## correct

Overrides the capture time or location of any file (not just photos).

- `--taken`: `2019-06-14 12:30`, `2019-06-14`, `2019-06`, or `2019` (local time, or with `Z` or an offset like `+02:00`).
- `--location`: a place name (same syntax as `--near`) or `LAT,LON`.
- `--reset taken` or `--reset location` restores the file's original metadata.
- Search, sorting, and `show` use corrected values; `show` also displays the original metadata.

Tags and corrections are stored as log records under
[Store format 1](store-format.md), so they survive `reindex`, travel with
backups and replicas, and are scrubbed if the file is removed.

## ocr

Runs OCR on scanned PDFs and photos of documents that have not been OCRed yet,
saving the extracted text in the store (see [OCR](metadata.md#ocr)).

```sh
castle ocr 6d941b40 a2c4                   # explicit files (including photos)
castle find --mime application/pdf --no-text --hashes | castle ocr -
castle find --path receipts --kind image --hashes | castle ocr --images -
castle ocr --lang deu+eng 6d941b40
```

- `-` reads one hash per line from stdin (as printed by `find --hashes`). Photos from stdin require `--images`; photos passed as arguments are always accepted.
- `--lang` overrides Tesseract languages (defaults to `ocr.languages`, or `eng`).
- Files already OCRed, PDFs with an existing text layer, and unsupported formats are refused with an explanation.
- Displays a progress bar followed by one status line per file (text found, no text found, or failed) and exits non-zero if any requested file was not OCRed.
- OCR runs without holding the store lock so other commands and `serve` remain unblocked. Saving each result acquires the exclusive lock; files removed or OCRed concurrently are skipped cleanly.

## show, stats, dups

- `show HASH`: prints all metadata, provenance, tags, corrections, similar photos, and text excerpt for a blob (any unambiguous hash prefix works).
- `stats`: summarizes sources, unique blobs, deduplication, and metadata coverage.
- `dups`: lists blobs ingested from multiple paths, largest first (`--limit`, default 20).
- `dups --similar`: groups visually similar photos (resized, re-encoded, or lightly edited), largest groups first. Within each group, the largest file comes first and each other photo shows its Hamming distance in bits.
  - `--threshold N` (0–16, default 8): maximum differing bits out of 64. Lower values (~4) catch re-encodes and resizes; higher values (10–12) catch crops and edits with more false positives.
  - Grouping is transitive: a chain of similar pairs merges into one group even if the endpoints exceed the threshold.
  - See [Similar photos](metadata.md#similar-photos) for supported formats.

## JSON output

`find`, `show`, `stats`, `tags`, `dups`, and `export` accept `--json` for
scripts and coding agents:

```sh
castle find --kind image --after 2019 --json | jq -r '.hits[].hash'
castle show 6d941b40 --json | jq .stored_at
```

- Prints a single JSON value on one line of stdout; informational notes (such as `no matches`) stay on stderr.
- Errors print a message to stderr, print nothing to stdout, and exit non-zero.
- Uses the same schemas as the web UI API.
- `find --json` cannot be combined with `--paths`, `--hashes`, or `--export`.
- **Compatibility:** new fields may be added over time, but existing fields will not be removed, renamed, or retyped. Ignore unknown fields.

| Command | Output shape |
|---------|--------------|
| `find` | `{"hits": [hit], "truncated", "near_place"}` |
| `show` | Blob details object (see below) |
| `stats` | Summary object matching `castle stats` |
| `tags` | `[{"tag", "count"}]` |
| `dups` | `[{"hash", "size", "copies", "sources": [source]}]` |
| `dups --similar` | `[[photo]]`, largest file first in each group |
| `export` | `{"to", "to_hex", "archive", "files": [file], "bytes"}` |

- `find --json` returns all matches unless `--limit` is passed. `truncated` is `true` when more matches existed than `--limit`. `near_place` holds the resolved `--near` place name or `null`.
- `hit`: `hash`, `size`, `kind`, `mime`, `first_seen` (Unix seconds of first ingest), `taken_at`, `paths` (sorted), `paths_hex`, `tags`, `lat`, `lon`.
- `source`: `device`, `path`, `path_hex`.
- `photo`: `hash`, `size`, `mime`, `distance` (bits from the group's first photo), `sources`.
- `show`: `hash`, `size`, `kind`, `mime`, `first_seen`, `camera`, `tags`, `taken_at`, `taken_source` (`exif`, `metadata`, `filename`, or `corrected`), `lat`, `lon`, `location_corrected`, `found` (original file metadata when corrected), `sources`, `text` (up to 20,000 characters) + `text_truncated`, `name` + `name_hex` (export filename), `similar` (up to 12 photos), `ocr` (`{"source": "pdf"|"image", "kept"}` or `null`), and `stored_at` + `stored_at_hex` (blob path in the store; CLI only, not in the web API).
- `export`: `to` (destination directory, created folder, or archive path), `archive` (boolean), `bytes` (total exported size), and `files` with `hash`, `path` + `path_hex`, `version` (older version number or `null`), and `reused` (true if an identical file already existed).
- Absent values are serialized as `null`, except optional `*_hex` fields which are omitted when not needed.

### Paths that are not UTF-8

Every path or filename field `X` (`path`, `paths`, `name`, `stored_at`, `to`)
follows one convention:

- `X` is text: valid UTF-8 runs verbatim, with invalid bytes escaped as `\xNN`. Because a real filename can literally contain `\xE9`, `X` alone can be ambiguous.
- `X_hex` holds the exact bytes in lowercase hex and is included only when `X`'s UTF-8 bytes differ from the raw bytes. When `X_hex` is absent, `X` is exact.
- `paths_hex` parallels `paths` element by element, using `null` for exact entries, and is omitted entirely if every path in the list is exact.
- See [Source paths](store.md#source-paths) for on-disk storage details.

## remove

- Prompts for confirmation before deleting; pass `--yes` to skip the prompt (required when stdin is not a terminal).
- Permanently deletes the blob, its OCR text, and its log history. See [Store: remove](store.md#remove).

## replicate

`castle replicate TO` copies everything `TO` is missing from the source store
(`--store`): log records, referenced blobs, and saved OCR text.

- Creates `TO` if it does not exist or is an empty directory.
- Refuses targets that are identical to, inside, or enclosing the source store.
- Run in both directions to synchronize two stores (e.g. a laptop and a backup drive). Repeated runs are no-ops when stores match.
- Re-hashes blobs while copying so a corrupt source blob triggers an error instead of propagating corruption.
- Removals win: content removed in either store is removed from both and will not be restored by replication, unless it was later re-ingested with `--allow-removed`.
- `--dry-run` reports planned copies and deletions without writing anything.
- Never modifies the source store. See [Store: Replication](store.md#replication).

### To another machine

`castle replicate HOST:PATH` replicates to a remote store over SSH (scp-style
targets such as `user@nas:castle` or `laptop:/srv/castle`).

- Invokes the system `ssh`, respecting `~/.ssh/config`, keys, and SSH agents. `castle` must be installed on the remote host; because non-interactive SSH skips `~/.profile`, pass `--remote-castle '~/.cargo/bin/castle'` (quoted so `~` expands remotely) if it is not on the default `PATH`.
- Relative paths and `~/...` resolve against the remote home directory.
- Both sides verify protocol and format compatibility before writing anything.
- The remote `castle` performs all writes in the same crash-safe order and re-hashes every received blob, rejecting truncated or corrupted transfers. Re-running resumes cleanly after an interruption.
- Fails immediately if the remote store is locked (waiting could deadlock bidirectional replication); retry once the remote command finishes.
- Remote progress bars render locally.
- The remote `castle` ignores remote config files, `CASTLE_CONFIG`, and `CASTLE_STORE` (see [Config: replicate over SSH](config.md#replicate-over-ssh)).
- Prefix local paths containing a colon before any slash with `./` (`./a:b`), and wrap IPv6 addresses in brackets (`user@[2001:db8::1]:castle`).

## service

`castle service install|uninstall|restart|status|open` manages `castle serve`
as a login background service (launchd on macOS, systemd on Linux). See
[Web UI: In the background](web-ui.md#in-the-background).

## export, open

- `castle export HASH... -o DIR` exports blobs into `DIR` (defaults to the current directory).
- Exported files use their last-ingested filename (adding a sniffed extension if none was present) and original mtime.
- Non-UTF-8 filenames are restored byte for byte where the filesystem allows it; on APFS, invalid bytes become the Unicode replacement character (`U+FFFD`).
- Never overwrites: clashing different files get a numbered suffix (trimmed to fit 255 bytes), while identical existing files are reused.
- New files use default destination permissions (respecting your umask). Duplicate hashes in one command are exported once.
- `-o` paths ending in `.zip`, `.tar.gz`, or `.tgz` are rejected without `--folder` (append `/` to target a directory with that name).
- `castle open HASH...` exports to a private OS temp directory and invokes `open` (macOS) or `xdg-open` (Linux), or `CASTLE_OPENER` if set, without holding the store lock.
- `open` waits for the opener command (not the launched application) and prints opened paths to stdout. The opener receives no stdin and writes to stderr; launched apps may keep stderr open, so callers capturing stderr (`2>&1`) may block until the app exits.
- `castle serve` and `castle service open` launch the browser using the same opener mechanism (`serve` does not wait for it).
- `--json` outputs exported file details (see [JSON output](#json-output)).

### --folder

`castle export --folder DEVICE:PATH [-o DIR|ARCHIVE]` reconstructs an ingested
folder hierarchy, matching the web UI's Folders view:

```sh
castle export --folder laptop:/home/sam/Pictures/2019 -o ~/Desktop   # writes ~/Desktop/2019/...
castle export --folder /home/sam/taxes -o taxes.zip                   # single device: DEVICE: optional
castle export --folder laptop:/home/sam/notes --all-versions -o notes.tar.gz
castle export --folder laptop:/home/sam/Pictures --kind image --after 2019 -o out
```

- `PATH` must be an absolute ingested directory without `.` or `..` components (trailing `/` optional). `DEVICE:` may be omitted if the store only contains files from one device.
- Output is rooted at the folder's own name (`--folder laptop:/a/b/baz -o DIR` writes `DIR/baz/...`). Exporting a device root (`laptop:/`) names the root after the device (replacing `/` with `_`, and `.`/`..` with `_`/`__`).
- Output paths are strictly confined inside the destination directory or archive root.
- Each path receives its latest ingested content under its exact ingested name (no extension added) and recorded mtime.
- `--all-versions` also writes earlier versions as `notes-v1.txt`, `notes-v2.txt`, etc., numbered oldest first by first ingest at that path. The latest version keeps the unnumbered name so earlier version numbers stay stable as new versions arrive.
- Name collisions (such as an existing file named `notes-v1.txt`, or a file colliding with a subdirectory) get numbered suffixes (`notes-v1 (1).txt`, `b (1)`), shortened to 255 bytes while preserving suffixes. Paths containing `.` or `..` components are skipped with a notice.
- All `find` filters are supported (`--text QUERY` for full text, `--path`, `--mime`, `--no-text`, `--kind`, `--after`, `--before`, `--tag`, `--near`, `--radius`). Filters test each path's current content, with `--path` matching the path itself; with `--all-versions`, matching paths include all of their versions.
- Matching zero files succeeds without writing anything.

Exporting to a directory:

- Uses the same filename byte preservation, non-overwriting behavior, and permissions as `castle export`.
- Exporting into an existing directory reuses identical files so interrupted exports resume cleanly. Two distinct paths that collide on a case-insensitive filesystem (`README` and `readme`) never overwrite each other; the second gets a numbered suffix.
- Prints each written path to stdout and a summary to stderr.

Exporting to an archive (`-o` ending in `.zip`, `.tar.gz`, or `.tgz`, without trailing `/`):

- Writes the same directory tree (`baz/...`) and refuses to overwrite an existing archive. Failed exports delete the partial archive; interrupted runs (`Ctrl-C`) leave it behind for manual cleanup.
- Files get mode `0644`, directories `0755`. Prints the archive path to stdout.
- **zip:** images, videos, audio, and archives are stored uncompressed; other files are deflated. Uses Zip64 automatically as needed. Filenames are UTF-8 (invalid bytes become `U+FFFD`; `\` and `:` become `_`, with numbered suffixes on collision). Timestamps are UTC (extended Unix timestamps for unzip/macOS; DOS time fields for Windows). Entries are streamed with data descriptors; streaming readers that reject stored data descriptors (such as Java's `ZipInputStream`) should use `.tar.gz` instead.
- **tar.gz:** preserves exact filename bytes (including non-UTF-8), uses fastest gzip compression, and stores whole-second timestamps.

## Locking and read-only stores

- Mutating commands (`ingest`, `remove`, `reindex`, `tag`, `untag`, `correct`) take an exclusive store lock.
- `ocr` takes a shared lock to inspect targets, releases the lock while Tesseract runs, and takes the exclusive lock to save each result.
- `replicate` takes a shared lock on the source and an exclusive lock on the destination (non-blocking over SSH).
- Read-only CLI commands (including `ingest --dry-run` and `replicate --dry-run`) take a shared lock, open SQLite read-only, and write nothing, so they work on read-only media.
- Concurrent Castle commands wait for the lock to clear.
- `castle locked -- <cmd>` holds a shared lock while `<cmd>` runs, blocking store mutations during [backups](backups.md). Requires a writable store.
- `castle serve` waits for the lock on startup; once running, requests return a busy error rather than blocking while another command mutates the store. Folder zip downloads release the lock before streaming. Saving tags, corrections, or OCR results acquires the exclusive lock (OCR jobs wait up to 10 minutes).
- If the SQLite index is outdated (older schema or behind the log), writable stores rebuild it automatically. On a read-only store (or if rebuild fails), an index that is merely behind the log or missing newer metadata is still used with a warning; an incompatible schema cannot be opened.
