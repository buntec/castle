# Commands

See the [quick tour](index.md#quick-tour) for common workflows, and run
`castle <command> --help` for every flag. `reindex` and `verify` are documented
in [Store](store.md#reindex).

## Progress

- `ingest`, `reindex`, `replicate`, `ocr`, and `verify --full` draw a progress
  bar on stderr when attached to a terminal.
- `backup` and `restore` show restic's own progress, then `restore` shows the
  bars of `reindex` and `verify --full`.
- When stderr is piped or redirected, no bar is drawn: `ingest` prints a count
  every 500 files, `reindex` prints start and summary lines, and `verify` prints
  only its report.

## Store location

Set with `--store`, `CASTLE_STORE`, or `store` in the
[config file](config.md). Defaults to `$XDG_DATA_HOME/castle/store`, or
`~/.local/share/castle/store` if `XDG_DATA_HOME` is unset or relative (per the
XDG specification).

## config

- `castle config` (or `config show`): prints each effective setting, its source,
  and the active config file path.
- `castle config init`: writes a commented example config file; never overwrites
  an existing file.
- See [Config file](config.md) for all options.

## skill

- `castle skill install` installs or updates the [agent skill](agent-skill.md) shortcut.
- `castle skill show` prints the guide embedded in this version of Castle.
- `castle skill remove` removes an unchanged shortcut and its Claude Code link.

These commands skip the config file and store. Install and remove require
an absolute `HOME`.

## info

- `castle info`: what this castle is and how it is set up:
  - its version, and the git commit when built from a git checkout (compare
    with [the releases](https://github.com/buntec/castle/releases));
  - the store, its index, and the config file in use (paths only, never the
    config's contents), each saying when it is not there;
  - the [service](#service)'s log: a file on macOS, the `journalctl` command
    on Linux (it logs to journald), and whether the service is installed;
  - each optional [external tool](install.md#optional-tools): found or
    missing, the package that provides it, what is lost without it, and its
    path and whether that came from `[tools]` in the config file or `PATH`
    (a `[tools]` path with no executable there is shown, as missing);
  - the OCR languages Tesseract has data for.
- `castle info --json`: the same as [JSON](#json-output).
- Shows things as they are now on disk. In the web UI's *About*, a tool
  installed or a config file written since `castle serve` started shows up,
  but `serve` reads the config file and finds tools only when it starts:
  restart it.
- Tesseract and (on Linux) `systemctl`, asked for the OCR languages and
  whether the service is installed, get 3 seconds each; past that, those
  are left out.
- Needs no store and takes no lock. Unlike other commands, it does not fail
  when `[tools]` names a path that is not an executable file: it reports it.
  The web UI shows the same in *About*.
- It goes nowhere: castle never checks for a newer version.

## ingest

- Copies files into the store without touching originals. On APFS, Btrfs, and
  XFS, same-volume copies use copy-on-write clones.
- `--paths-from FILE` reads NUL-separated file and directory paths from
  `FILE` or from stdin with `--paths-from -`. For example,
  `find ./photos -type f -name '*.jpg' -print0 | castle ingest --paths-from -`.
  Unlike `xargs -0`, which can split long lists into several commands, Castle
  processes the whole list and any path arguments under one lock with one
  progress bar and one summary.
  - For `--paths-from -`, pipe or redirect the list into stdin. Castle
    refuses to read paths from an interactive terminal.
  - Relative paths start in the current directory. NUL separators preserve
    newlines and non-UTF-8 bytes in names. The final NUL is optional.
  - Castle ignores empty entries. With no paths in the list or on the command
    line, it prints a note and a zero-file summary and succeeds.
- `--root-path DIR` records source paths as if `DIR` were `/`. Castle still
  reads the paths you give it. For example,
  `castle ingest /Volumes/Old/home --root-path /Volumes/Old --device old-disk`
  records `/Volumes/Old/home/note.txt` as `/home/note.txt` on `old-disk`.
  - `--root-path` requires `--device NAME`, even with `--dry-run`. Give the
    backup a distinct name. If you use this machine's hostname, Folders
    groups backup and local files at matching paths as versions and shows
    the last one ingested as current. Castle also compares those files when
    checking for changes.
  - Castle resolves symlinks in `DIR` and each input path. If any path
    falls outside `DIR`, the command fails before ingesting any files.
  - Use `--dry-run` to preview the paths Castle would record. The preview
    quotes paths containing control characters and escapes those characters
    so each path fits on one line.
  - A file directly inside `DIR` is recorded as `/name`. If `DIR` is the file
    itself, its recorded path is `/`. Use `castle export HASH` for that file.
    `export --folder` skips it because there is no filename to recreate.
    In Folders, open the file by clicking `/`. Only the folder has a checkbox
    for that path, which selects everything under it.
  - The unchanged-file and `--skip-dups` checks use the recorded path.
- Skips hashing a file when the same device and path were ingested before
  with the exact same size and nanosecond mtime, and its blob is still in the
  store. Pass `--rehash` to hash everything.
- Use `--skip-dups` to omit new paths for content already stored so the run
  adds nothing to [`castle dups`](#show-stats-dups).
  - If Castle has recorded the same content at this path on this device,
    it still updates the modification time. A later run can then skip hashing
    the unchanged file.
  - For identical copies of new content, Castle records only the first path
    reported by a worker. Workers run in parallel, so any copy can win.
  - Castle hashes skipped copies again on later runs because it has no
    device and path record to check for changes.
  - The summary shows how many paths Castle skipped, including with
    `--dry-run`, e.g. `3 already in store (2 paths not recorded)`.
- Exits non-zero if any file fails, keeping successfully stored files so scripts
  can gate deleting originals on its exit status.
- Once ingested, originals can be deleted. The store holds the content and
  the log records where it came from. By default the log includes every
  source path. With `--skip-dups` it omits new paths for duplicate content.
- Skips `.stfolder`, `.stversions`, `.stignore`, `.DS_Store`, and Syncthing temp
  files by default. Add more with `--exclude NAME`.
- `--ocr` runs OCR on new scans as they arrive (see [OCR](metadata.md#ocr)).
  Enable by default with `ocr.on_ingest` in the [config file](config.md), or
  disable for one run with `--no-ocr`.
- Previously removed content is refused unless `--allow-removed` is passed.
- By default, `--tag T` (repeatable) tags new, duplicate and unchanged content.
  Run it again with a new tag to tag a folder ingested before.
  - With `--skip-dups`, Castle tags only content newly ingested in this run,
    once per blob even if several files share it. Rehashing an existing file
    does not make its content new.
  - Add `--tag-dups` to apply all requested tags to existing content too,
    including unchanged files, while still skipping new paths for duplicates.
    This requires both `--skip-dups` and at least one `--tag`.
  - Castle never tags content skipped as previously removed. Tags follow the
    rules of [`castle tag`](#tag-untag-tags). A bad tag stops the run before it starts.
  - The summary counts eligible blobs that gained a tag and those that already
    had all requested tags. `--dry-run` previews these counts.
- `--device NAME` records provenance under `NAME` instead of the hostname (must
  be non-empty). Other commands always log under the hostname.
- Non-UTF-8 source paths are kept byte for byte (see
  [Source paths](store.md#source-paths)) and shown with invalid bytes as `\xNN`.
- The web UI can add files too, from any browser it serves: see
  [Adding files](web-ui.md#adding-files).

### iCloud Drive

- On macOS, files in iCloud Drive that were evicted ("Optimize Mac Storage")
  are downloaded as castle reads them, so ingesting a folder there may take a
  while and needs a network connection. castle allows these downloads even when
  the process that started it (a terminal multiplexer, say) forbids them.
- A file that still cannot be downloaded (offline, for example) fails like any
  unreadable file, with `stored only in iCloud and could not be downloaded`;
  the rest are ingested. The run ends with one note counting such files. Download
  them first (in Finder: *Download Now*, or `brctl download ~/Documents/Trips`),
  then ingest again: files already stored are skipped as unchanged.

## find

Filters combine with logical AND:

| Filter | Matches |
|--------|---------|
| `TEXT` | Full text using [SQLite FTS5 syntax](https://sqlite.org/fts5.html#full_text_query_syntax), e.g. `lease AND 2019` or `"exact phrase"`. Includes titles (`title:WORD`), authors and artists (`author:WORD`), and albums (`album:WORD`) |
| `--artist NAME` | Any track artist or the album artist containing `NAME` (literal substring, case-insensitive) |
| `--album NAME` | Album name containing `NAME` (literal substring, case-insensitive) |
| `--path S` | Source path containing `S` (literal substring, case-insensitive) |
| `--path-glob G` | Source path matching the glob `G` as a whole (case-insensitive; see [below](#--path-glob)) |
| `--kind K` | `image`, `video`, `audio`, `document`, `text`, `archive`, `other` |
| `--mime P` | MIME type prefix: `image/`, `application/pdf` |
| `--no-text` | Files with no indexed body text, even if they have searchable metadata |
| `--after` / `--before` | Capture time, [document date](metadata.md#documents) or [audio date](metadata.md#audio) as an ISO prefix: `2019`, `2019-06`, `2019-06-01` |
| `--tag T` | Files with tag `T` (repeatable; must match all) |
| `--near P` / `--radius KM` | Files within `KM` (default 5) of a place name or `LAT,LON` |

Searchable metadata comes from [books](metadata.md#books-epub-mobi),
[comics](metadata.md#comics-cbz-cbr), [Office documents](metadata.md#office-documents)
and [audio](metadata.md#audio). For example, `castle find author:quill` can
find both books and recordings. Use `castle find --artist quill --album harbour`
to narrow the search to recordings.

Output formats: a table (default), `--paths` (stored blob paths), `--hashes`
(full hashes for piping into `castle tag`/`untag`/`ocr`), `--json`
([JSON output](#json-output)), or `--export DIR`.

- Table output shows 50 results (`find.limit` in the [config file](config.md))
  unless `--limit` is passed. `--export`, `--paths`, `--hashes`, and `--json`
  return all matches unless `--limit` is given.
- For `--after` and `--before`, imprecise capture times (year or month only)
  span that whole period and match if they overlap the range.
- `--sort taken|name|size|type|added` (default `taken`); `--desc` reverses it.
  `added` is when the content was first ingested (since its last `remove`).

### --path-glob

Matches a source path against a glob ([globset](https://docs.rs/globset)
syntax). Like `--path`, it matches if any of a file's paths does, and both can
be given.

| Syntax | Matches |
|--------|---------|
| `*` | Any text, also across `/` |
| `?` | Any one character |
| `**` | Any folders: `/home/**/notes.txt` |
| `[abc]`, `[a-z]` | One of these characters; `[!abc]` none of them |
| `{a,b}` | Either pattern |
| `\*` | A literal `*`: `\` escapes any special character |

| Pattern | Matches |
|---------|---------|
| `*.jpg` | Every path ending in `.jpg`, in any folder |
| `*.{jpg,png,heic}` | Any of those extensions |
| `*/2019/*.pdf` | PDFs anywhere below a folder named `2019` |
| `*invoice*` | The same as `--path invoice` |

- The pattern must match the whole path: `notes.txt` matches nothing, as
  paths are absolute; write `*/notes.txt`.
- Case is ignored, also beyond ASCII (Unicode case folding): `*/ümlaut.txt`
  matches `/a/Ümlaut.txt`, and `*strasse*` matches `Straße`.
- Paths are matched by their exact bytes ([Source paths](store.md#source-paths)):
  `?` and `[...]` match one byte, so a letter beyond ASCII (`é`) takes `??` or `*`.
- An invalid pattern (an unclosed `{` or `[`) is an error.

### --near

Accepts `LAT,LON` coordinates or a city or town name.

- Place names resolve against an offline gazetteer of ~34,000 places built into
  the binary (GeoNames places with 15,000+ population, plus capitals and city
  districts). Searches never leave your machine.
- Matching ignores case, accents, and hyphens, and works in other languages and
  scripts (`München`, `Lisboa`, `東京`).
- An unqualified name picks the most populous place with that primary name,
  falling back to alternate names.
- Narrow with comma-separated region or country qualifiers: `Paris, Texas`,
  `Paris, TX`, `Paris, US`.
- Ambiguous qualifiers fail (`Richmond, CA`: Canada or California?); spell it
  out or give both (`Richmond, CA, US`).
- Standalone countries and regions are not places unless a city shares the name
  (`Singapore`).
- `find` prints the chosen place; the web UI displays it with the results.

## tag, untag, tags

- Tags are labels up to 100 characters without commas.
- Case-insensitive under Unicode case folding (`Straße` = `STRASSE`). Adding an
  existing tag keeps its stored spelling.
- `-` reads hashes from stdin.
- `castle ingest --tag T` tags files as they are ingested (see
  [ingest](#ingest)).

## correct

Overrides the capture time or location of any file (not just photos).

- `--taken`: `2019-06-14 12:30`, `2019-06-14`, `2019-06`, or `2019` (local time,
  or with `Z` or an offset like `+02:00`).
- `--location`: a place name (as for `--near`) or `LAT,LON`.
- `--reset taken` (or `location`) restores the file's own metadata.
- Search, sorting, and `show` use corrected values; `show` also displays the
  original metadata.

Tags and corrections are log records under [Store format 1](store-format.md),
so they survive `reindex`, travel with backups and replicas, and are dropped if
the file is removed.

## ocr

Runs OCR on scanned PDFs and photos of documents that have not been OCRed yet,
saving the extracted text in the store (see [OCR](metadata.md#ocr)).

```sh
castle ocr 6d941b40 a2c4                   # explicit files (including photos)
castle find --mime application/pdf --no-text --hashes | castle ocr -
castle find --path receipts --kind image --hashes | castle ocr --images -
castle ocr --lang deu+eng 6d941b40
```

- `-` reads one hash per line from stdin (as printed by `find --hashes`). Photos
  from stdin require `--images`; photos named as arguments are always accepted.
- `--lang` overrides Tesseract languages (default: `ocr.languages`, else `eng`).
- Refuses files already OCRed, PDFs with a text layer, and unsupported types,
  explaining why.
- Draws a progress bar, then prints one line per file (text found, no text
  found, or failed), exiting non-zero if any requested file was not OCRed.
- Runs without the store lock so other commands and `serve` stay unblocked.
  Saving each result acquires the exclusive lock; files removed or OCRed
  concurrently are skipped.

## show, stats, dups

- `show HASH`: prints metadata (for a book, comic or Office document also its
  title, authors and the rest of its metadata: [books](metadata.md#books-epub-mobi),
  [comics](metadata.md#comics-cbz-cbr), [Office](metadata.md#office-documents)), provenance, tags,
  corrections, and a text excerpt for one blob (a hash prefix is enough; `--json` also includes similar
  photos and OCR state).
- `stats`: summarizes sources, unique blobs, deduplication, and metadata
  coverage (photos and videos with a capture time or location, documents with
  text or a date).
- `dups`: lists content ingested from multiple paths, largest first (`--limit`,
  default 20).
- `dups --similar`: groups visually similar photos (resized, re-encoded, or
  lightly edited), largest groups first. Within a group, the largest file comes
  first, with each other photo's bit distance from it.
  - `--threshold N` (0-16, default 8): differing bits out of 64. Around 4
    catches re-encodes and resizes; 10-12 also catches crops and edits with more
    unrelated matches.
  - Grouping is transitive: a chain of similar pairs merges into one group even
    if its ends exceed the threshold.
  - Supported formats: [Similar photos](metadata.md#similar-photos).

## JSON output

`find`, `show`, `stats`, `tags`, `dups`, `export`, and `info` accept `--json` for
scripts and agents:

```sh
castle find --kind image --after 2019 --json | jq -r '.hits[].hash'
castle show 6d941b40 --json | jq .stored_at
```

- Prints one JSON value on one line of stdout; notes such as `no matches` stay
  on stderr.
- Errors print a message on stderr, nothing on stdout, and exit non-zero.
- Uses the same schemas as the web UI API.
- `find --json` cannot be combined with `--paths`, `--hashes`, or `--export`.
- Stability: fields may be added, never removed, renamed, or retyped. Ignore
  unknown fields.

| Command | Output shape |
|---------|--------------|
| `find` | `{"hits": [hit], "truncated", "near_place"}` |
| `show` | Blob details object (below) |
| `stats` | Summary object matching `castle stats` |
| `tags` | `[{"tag", "count"}]` |
| `dups` | `[{"hash", "size", "copies", "sources": [source]}]` |
| `dups --similar` | `[[photo]]`, largest file first in each group |
| `export` | `{"to", "to_hex", "archive", "files": [file], "bytes"}` |
| `info` | Setup object (below) |

- `find --json` returns all matches unless `--limit` is passed. `truncated` is
  `true` if more matched than `--limit`. `near_place` is the resolved `--near`
  place name or `null`.
- A hit: `hash`, `size`, `kind`, `mime`, `first_seen` (Unix seconds of first
  ingest), `taken_at`, `paths` (sorted), `paths_hex`, `tags`, `lat`, `lon`.
- A source: `device`, `path`, `path_hex`.
- A photo: `hash`, `size`, `mime`, `distance` (bits from the group's first),
  `sources`, `path_count` (all source paths), `tags`, `taken_at` and
  `has_location` (boolean). Date and location include corrections.
- `show`:
  - `hash`, `size`, `kind`, `mime`, `first_seen`, `camera`, `tags`
  - `taken_at`, `taken_source`: `exif` (photos), `metadata` (videos' container,
    PDFs' Info dictionary, ebooks' and comics' publication date, Office
    documents' creation date, audio release day), `filename`, or `corrected`
  - `lat`, `lon`, `location_corrected`, `found` (original metadata when
    corrected)
  - `sources`, `similar` (up to 12 photos)
  - `audio` contains [audio metadata](metadata.md#audio) or is `null` when
    none is available. Fields are `title`, `artists` (list), `album`,
    `album_artist`, `track`, `track_total`, `disc`, `disc_total`, `released`,
    `genres` (list), `composers` (list), `comment` and `duration_ms` (milliseconds).
    A full release day sets `taken_at` ahead of the filename. A year or month
    alone stays in `released` and the first dated filename supplies `taken_at`.
  - `doc`: what a book or document says about itself
    ([EPUB, MOBI](metadata.md#books-epub-mobi), [FB2](metadata.md#fictionbook-fb2),
    [comic](metadata.md#comics-cbz-cbr), [Office](metadata.md#office-documents)),
    or `null`: `title`, `authors` (list), `language`, `publisher`, `published`
    (`2014`, `2014-03` or `2014-03-09`), `isbn`, `identifier`, `subjects`
    (list), `description`, `created`, `modified` (same form as `taken_at`)
  - `text` (up to 20,000 characters), `text_truncated`
  - `name`, `name_hex` (export filename)
  - `ocr` (`{"source": "pdf"|"image", "kept"}` or `null`)
  - `stored_at`, `stored_at_hex` (blob file in the store; CLI only, not in the
    web API)
- `export`:
  - `to`, `to_hex` (destination directory; with `--folder`, the created or
    updated folder, or the archive), `archive` (boolean), `bytes` (total size)
  - Each file: `hash`, `path`, `path_hex`, `version` (older version number or
    `null`), `reused` (true if an identical file was already there)
- `info`:
  - `version`, `commit` (short git hash, or `null` when built without git)
  - `store`, `store_exists`, `index` (paths)
  - `config`: `{"path", "exists", "loaded"}`, or `null` when `HOME` is not
    set; `exists`: there now, `loaded`: read when castle started (they
    differ in `/api/info` when the file was created or removed since)
  - `service`: `installed` (boolean, or `null` when that cannot be told in
    time),
    `log_file` (macOS), `log_command` (Linux); `null` where they do not apply
  - `tools`: `[{"name", "found", "path", "from", "package", "without"}]`, every
    optional tool; `found`: an executable is at `path` now; `from` is
    `config` or `PATH` (`null` when not on PATH); a `[tools]` path is given
    even when nothing is there (`found` false); `without` is what is lost
    without it
  - `ocr_languages`: list, or `null` without Tesseract or when it does not
    answer in time
  - Paths are display text, with no `*_hex` fields.
- Absent values are `null`, except optional `*_hex` fields which are omitted
  when not needed.

### Paths that are not UTF-8

Every path or name field `X` (`path`, `paths`, `name`, `stored_at`, `to`) uses
one rule:

- `X` is display text: valid UTF-8 verbatim, invalid bytes as `\xNN`. Because a
  filename may literally contain `\xE9`, `X` alone can be ambiguous.
- `X_hex` holds the exact bytes in lowercase hex, present only when `X`'s UTF-8
  bytes differ from the raw bytes. Without it, `X` is exact.
- `paths_hex` parallels `paths` element by element (`null` for exact entries)
  and is omitted when every path in the list is exact.
- Storage details: [Source paths](store.md#source-paths).

## remove

- Prompts before deleting; `--yes` skips the prompt (required without a
  terminal).
- Permanently deletes the blob, its OCR text, and its log history. See
  [Store: remove](store.md#remove).
- The web UI does the same for the files it shows, unless turned off with
  `serve.allow_remove = false` (see [Deleting files](web-ui.md#deleting-files)).

## replicate

`castle replicate TO` copies to `TO` what it lacks from the source store
(`--store`): log records, referenced blobs, and saved OCR text.

- Creates `TO` if missing or an empty directory.
- Refuses `TO` if it is the source store, inside it, or encloses it.
- Run both ways to merge two stores (e.g. a laptop and a backup drive). Running
  again copies nothing new.
- Re-hashes blobs as they are copied so a corrupt source blob is an error rather
  than a corrupt copy.
- Removals win: content removed in either store is removed in both and never
  brought back by replication, unless re-ingested later with `--allow-removed`.
- `--dry-run` reports planned copies and deletions without writing anything.
- The source store is read-only. See [Store: Replication](store.md#replication).

### To another machine

`castle replicate HOST:PATH` replicates to a store on another machine over SSH
(scp syntax: `user@nas:castle`, `laptop:/srv/castle`).

- Invokes the system `ssh`, respecting `~/.ssh/config`, keys, and agents.
  `castle` must be installed on the remote host; since non-interactive SSH does
  not read `~/.profile`, pass `--remote-castle '~/.cargo/bin/castle'` (quoted so
  `~` expands remotely) if it is not on the default `PATH`.
- Relative paths and `~/...` resolve in the remote home directory.
- Both sides must speak the same replication protocol; a missing, too-old, or
  newer `castle` on the remote host fails before anything is written.
- The remote `castle` writes in the same crash-safe order and re-hashes every
  blob, rejecting truncated or damaged transfers. Re-running resumes after an
  interruption.
- Never waits for a remote lock (waiting could deadlock bidirectional
  replication); fails immediately if the remote store is busy.
- Remote progress bars render locally.
- The remote `castle` reads no config file, `CASTLE_CONFIG`, or `CASTLE_STORE`
  (see [Config: replicate over SSH](config.md#replicate-over-ssh)).
- Write `./a:b` for a local path with a colon before any slash, and bracket IPv6
  hosts (`user@[2001:db8::1]:castle`).

## backup, restore

- `castle backup [-- RESTIC_ARGS...]` snapshots the store with restic, under
  the lock `locked` takes, leaving out the index and other derived files, and
  tagged `castle`. Arguments after `--` go to `restic backup`; it exits with
  restic's status.
- `castle restore [DIR]` restores the newest snapshot tagged `castle` (or
  `--snapshot ID`) into `DIR`, or else into the store (`--store`, ...), which
  must be missing or an empty directory. Then it runs `reindex` and
  `verify --full` there, and exits non-zero if either finds a problem.
- `castle restore --check` does that in a temporary directory in `$TMPDIR`,
  then deletes it.
- The repository and password come from restic's environment or `[backup]` in
  the [config file](config.md). See [Backups](backups.md).

## service

`castle service install|uninstall|restart|status|open|sign-out` runs `castle serve` at
login (launchd on macOS, systemd on Linux). See
[Web UI: In the background](web-ui.md#in-the-background).

## export, open

- `castle export HASH... -o DIR` exports blobs into `DIR` (default: current
  directory).
- Exported files keep their last-ingested name (adding a sniffed extension if
  absent) and original mtime.
- Non-UTF-8 filenames are recreated byte for byte where the filesystem allows;
  on APFS, invalid bytes become `U+FFFD`.
- Never overwrites: a different file with the same name gets a numbered suffix
  (shortened to fit 255 bytes); an identical file is reused.
- Permissions follow your umask. Duplicate hashes in one command export once.
- `-o` ending in `.zip`, `.tar.gz`, or `.tgz` is refused without `--folder`
  (end with `/` for a directory of that name).
- `castle open HASH...` exports into a new private temp folder (cleaned up by
  the OS) and runs `open` (macOS), `xdg-open` (Linux), or `CASTLE_OPENER`,
  failing if the opener reports an error. Does not hold the store lock.
- `open` waits for the opener only (not the launched app) and prints opened
  paths on stdout. The opener receives no stdin and writes to stderr; a launched
  app may keep stderr open, so capturing stderr (`2>&1`) may wait until it
  quits.
- `castle serve` and `castle service open` use the same opener for the web UI
  link (`serve` does not wait for it).
- `--json` prints exported file details (see [JSON output](#json-output)).

### --folder

`castle export --folder DEVICE:PATH [-o DIR|ARCHIVE]` recreates an ingested
folder and its subfolders, matching the web UI's Folders view:

```sh
castle export --folder laptop:/home/sam/Pictures/2019 -o ~/Desktop   # ~/Desktop/2019/...
castle export --folder /home/sam/taxes -o taxes.zip                   # one device: DEVICE: optional
castle export --folder laptop:/home/sam/notes --all-versions -o notes.tar.gz
castle export --folder laptop:/home/sam/Pictures --kind image --after 2019 -o out
```

- `PATH` must be an absolute ingested directory without `.` or `..` parts
  (trailing `/` optional). `DEVICE:` can be omitted if the store has files from
  one device only.
- Rooted at the folder's own name (`--folder laptop:/a/b/baz -o DIR` writes
  `DIR/baz/...`). A device root (`laptop:/`) is named after the device (`/` as
  `_`, `.`/`..` as `_`/`__`).
- Output paths never escape the destination directory or archive root.
- Each path gets its latest ingested content under its exact ingested name (no
  extension added) and recorded mtime.
- `--all-versions` also writes older contents as `notes-v1.txt`, `notes-v2.txt`,
  etc., numbered oldest first by first ingest at that path. Current content
  keeps the plain name so older version numbers never shift.
- Collisions get numbered suffixes: a source path named like a generated version
  (`notes-v1.txt` becomes `notes-v1 (1).txt`), or a file colliding with a folder
  (the folder becomes `b (1)`). Names shorten to 255 bytes while keeping
  numbers. Castle skips paths with `.` or `..` parts and files recorded as
  `/` with no filename to recreate, and reports how many it skipped.
- All `find` filters apply (`--text QUERY`, `--path`, `--path-glob`, `--mime`,
  `--artist`, `--album`, `--no-text`, `--kind`, `--after`, `--before`, `--tag`,
  `--near`, `--radius`).
  They test each path's current content (`--path` and `--path-glob` match the
  path itself); with
  `--all-versions`, a matching path brings all its versions.
- Matching nothing succeeds without writing anything.

Into a directory:

- Uses the same non-UTF-8 handling, non-overwriting rules, and permissions as
  `castle export`.
- Reuses identical files in an existing directory so interrupted exports resume
  cleanly. Distinct paths that collide on a case-insensitive filesystem
  (`README` and `readme`) do not reuse each other; the second gets a number.
- Prints written paths to stdout and a summary to stderr.

Into an archive (`-o` ending in `.zip`, `.tar.gz`, or `.tgz`, not `/`):

- Holds the same tree (`baz/...`) and refuses to replace an existing file.
  Failed exports delete the archive; interrupted runs (`Ctrl-C`) leave it behind
  to remove manually.
- Files get mode `0644`, folders `0755`. Prints the archive path to stdout.
- **zip:** images, videos, audio, and archives are stored uncompressed; all
  other files are deflated. Zip64 is used as needed. Names are UTF-8 (non-UTF-8
  bytes become `U+FFFD`, `\` and `:` become `_`, collisions get numbers). Times
  are in UTC (the DOS time field, read by Windows, has no time zone; `unzip` and
  macOS read the extended Unix timestamp). Entries are streamed with data
  descriptors; streaming readers that reject stored (uncompressed) entries with
  data descriptors (such as Java's `ZipInputStream`) should use `.tar.gz`.
- **tar.gz:** keeps exact filename bytes (including non-UTF-8), uses fastest
  gzip compression, and stores whole-second timestamps.

## mount

On Linux, install `fuse3` and make sure the kernel provides `/dev/fuse`.
On macOS 27 or later, Castle uses the built-in NFS client over a private
Unix socket. It opens no network port.

Choose an existing empty directory you own outside the store. On macOS,
Castle reports the path used by the system mount table. For example, a path
under `/System/Volumes/Data/Users` can appear under `/Users`.

```sh
mkdir ~/archive
castle mount ~/archive
# Or mount just the matching files
castle mount ~/archive --kind image --tag travel --after 2019
castle mount ~/archive 'invoice AND 2021' --path-glob '*.pdf'
# Browse all tags, or just two folders with files also tagged family
castle mount ~/archive --layout tags
castle mount ~/archive --layout tags=taxes,travel --tag family
```

- `--layout folders` (the default) shows devices and source paths, as in
  Folders. See [the naming rules](store.md#read-only-mounts).
- `--layout tags` shows one flat folder per tag. Each matching file appears
  once in each of its tag folders. Untagged files stay hidden. Files use
  their [export](#export-open) names. If names clash, each gets `~` and at least
  eight digits of its hash before the extension.
- `--layout tags=taxes,travel` shows only the listed folders. Tag matching
  ignores case. Folder names use the spelling in the list or, without a
  list, the spelling from `castle tags`. Castle replaces slashes and the dots
  in `.` and `..` with underscores and adds a hash suffix when needed.
- Use [find](#find) filters and optional search text after the directory.
  As in Folders, `--path` and `--path-glob` test each source path itself.
  Other filters test its current content. A matching older version stays hidden.
  In a tag folder the export name may come from a different source path.
- Each refresh applies the search again. Empty folders disappear unless
  you listed them explicitly. Castle reports empty results at startup and
  keeps the mount live so tagging a file can make it appear.
- Only the mounting user can browse the tree. It is read-only. Changes from
  other commands and `castle serve` appear automatically. Castle normally
  checks once a second and keeps the previous listing while a writer is busy.
  After a slow refresh it waits longer to leave time for other commands.
  See [refresh timing](store.md#read-only-mounts).
- After `castle remove`, new opens fail immediately on Linux. On macOS,
  the NFS client can share an existing open until the directory refreshes,
  typically within a few seconds. Programs that already have the file open
  can finish reading it.
- If the index falls behind the log or becomes incompatible, the mount warns
  once and keeps serving the previous listing. Run `castle reindex` with the
  mounting version of Castle to refresh it.
- Leave the command running in the foreground. Press Ctrl-C or send SIGTERM
  to unmount. Closing the terminal (SIGHUP) also unmounts the folder.
- On Linux the mount disappears while Castle keeps serving open handles.
  Press Ctrl-C again or send SIGTERM again to quit immediately. Further reads
  may fail. To unmount from another terminal or clear a disconnected mount
  after a crash, run `fusermount3 -u ~/archive`.
- On macOS, use Finder’s **Go → Go to Folder** and enter `~/archive`.
  The mount uses `nobrowse` so it stays out of the sidebar. Castle forces a
  busy mount to detach even with Finder open. Open readers may get errors.
  If Castle is still waiting on a stalled read, press Ctrl-C again or send
  SIGTERM again to quit. A watcher unmounts after a crash. If the mount
  point is still busy, wait a few seconds and retry. If needed, run
  `umount -f ~/archive`.
- **Privacy.** Editors, thumbnailers, search indexers and backup tools may
  keep their own copies. `castle remove` cannot erase those copies. On
  macOS 27.3, Spotlight found no test text under the mount. Finder and
  Quick Look showed no copies in the caches we could inspect, but macOS
  protected the thumbnail database. Assume previews may persist.

## Locking and read-only stores

- Mutating commands (`ingest`, `remove`, `reindex`, `tag`, `untag`, `correct`)
  take an exclusive lock.
- `mount` takes a shared lock while reading the index.
  Background checks skip a busy store. Filesystem requests take no store lock.
- `ocr` takes a shared lock to inspect targets, releases it while Tesseract
  runs, and takes the exclusive lock to save each result.
- `replicate` takes a shared lock on the source and an exclusive lock on the
  destination (tried without waiting over SSH).
- `info`, `config` and `skill` read no store and take no store lock.
  `skill install` and `skill remove` lock `~/.agents/skills` while making changes.
- Read-only CLI commands (including `ingest --dry-run` and
  `replicate --dry-run`) take a shared lock, open SQLite read-only, and write
  nothing, so they work on a read-only copy.
- Another Castle process waits until the lock is free.
- `castle locked -- <cmd>` holds a shared lock while `<cmd>` runs, blocking
  writes during [backups](backups.md). `castle backup` holds it while restic
  runs. Both require a writable store.
- `castle serve` waits for the lock at startup. Once running, index reads wait
  briefly and return a busy error if another command still holds the write
  lock. Folder zip downloads hold the lock only while listing files, not
  while streaming. Saving tags, corrections, or OCR results takes the
  exclusive lock (OCR jobs wait up to 10 minutes).
- **Exception:** if the index is stale (older schema or behind the log),
  writable stores rebuild it first. On a read-only copy, or if the rebuild
  fails, an index that only lacks newer metadata or log records is still used
  with a warning; an index with changed tables cannot be read.
