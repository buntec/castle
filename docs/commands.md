# Commands

See the [README](../README.md#usage) for a quick tour. `castle <command> --help`
lists every flag. `reindex` and `verify` are covered in [store](store.md#reindex).

## Progress

- `ingest`, `reindex`, `replicate`, `ocr` and `verify --full` show a progress
  bar on stderr when it is a terminal.
- Piped or redirected, there is no bar. `ingest` prints a count every 500
  files instead; `reindex` prints only its start and summary, `verify` only
  its report.

## Store location

`--store`, `CASTLE_STORE` or `store` in the [config file](config.md). Default:
`$XDG_DATA_HOME/castle/store`, or `~/.local/share/castle/store` if
`XDG_DATA_HOME` is unset or relative (as the XDG spec says).

## config

- `castle config` (or `config show`): the settings in effect, where each comes
  from, and the config file in use.
- `castle config init`: writes a commented example config file; never replaces one.
- Details in [config](config.md).

## ingest

- Copies files into the store; originals are never touched. On APFS, Btrfs and
  XFS, copies on the same volume are copy-on-write clones.
- Skips a file only if the same device and path were ingested before with the
  same size and the same mtime (to the nanosecond), and its content is still in the store.
  Anything else is hashed again. `--rehash` hashes everything.
- Exits with an error if any file failed. Stored files stay stored, so a script
  can gate deleting originals on the exit status.
- Once ingested, originals can be deleted: the store has the content and the
  log remembers where it came from.
- Skipped by default: `.stfolder`, `.stversions`, `.stignore`, `.DS_Store` and
  Syncthing temp files. Add more with `--exclude NAME`.
- `--ocr` OCRs new scans as they arrive (see [metadata](metadata.md#ocr)).
  `ocr.on_ingest` in the [config file](config.md) turns it on by default;
  `--no-ocr` turns it off.
- Content that was removed is refused unless you pass `--allow-removed`.
- `--device NAME` records sources under that device name instead of the
  hostname. Must not be empty. Other commands always log under the hostname.
- Paths that are not valid UTF-8 are kept exactly (see
  [store](store.md#source-paths)). They show with each invalid byte as `\xNN`.

## find

Filters combine (all must match):

| filter                    | matches                                                   |
|---------------------------|-----------------------------------------------------------|
| `TEXT`                    | full text, [FTS5 syntax](https://sqlite.org/fts5.html#full_text_query_syntax): `lease AND 2019`, `"exact phrase"` |
| `--path S`                | a source path containing `S` (literal, ignoring case)    |
| `--kind K`                | `image`, `video`, `audio`, `document`, `text`, `archive`, `other` |
| `--mime P`                | a MIME type starting with `P`: `image/`, `application/pdf` |
| `--no-text`               | no indexed text, e.g. scans                               |
| `--after` / `--before`    | capture time, ISO prefix: `2019`, `2019-06`, `2019-06-01` |
| `--tag T`                 | has tag `T`                                               |
| `--near P` / `--radius KM`| within `KM` (default 5) of a place or `LAT,LON`           |

Output: a table, or `--paths` (stored files), `--hashes` (full hashes, for
`castle tag NAME -`), `--json` (see [JSON output](#json-output)) or `--export DIR`.

- Shows 50 results (`find.limit` in the [config file](config.md)) unless you
  pass `--limit`. `--export`, `--paths`, `--hashes` and `--json` give all
  matches unless you pass one.
- `--after` / `--before`: a capture time known only to the year or month stands
  for that whole period, and matches if it overlaps the range.
- `--tag` can be repeated; files must have all of them.
- `--sort taken|name|size|type|added` (default `taken`); `--desc` reverses it.
  `added` is when the content was first ingested (since its last `remove`).

### --near

Takes `LAT,LON` or a city or town name.

- Names come from an offline list of about 34,000 places built into the binary
  (GeoNames places with 15,000+ people, plus capitals and city districts).
  Searches never leave your machine.
- Matching ignores case, accents and hyphens, and works in other languages and
  scripts (`München`, `Lisboa`, `東京`).
- A name means the most populous place with that main name, or else the most
  populous place with it as an alternate name.
- Narrow it with a region or country after commas: `Paris, Texas`, `Paris, TX`,
  `Paris, US`.
- An ambiguous qualifier is an error (`Richmond, CA`: Canada or California?).
  Write it out or give both: `Richmond, CA, US`.
- A country or region on its own is not a place (unless a city has that name,
  like `Singapore`).
- `find` prints which place it chose; the web UI shows it with the results.

## tag, untag, tags

- A tag is any label up to 100 characters, without commas.
- Not case-sensitive, by Unicode's rules (`Straße` = `STRASSE`). A new use of
  a tag takes the spelling it already has in the store.
- `-` reads hashes from stdin.

## correct

Overrides a file's capture time or location (any file, not just photos).

- `--taken`: `2019-06-14 12:30`, `2019-06-14`, `2019-06` or `2019`. Local time,
  or with `Z` or an offset like `+02:00` if known.
- `--location`: a place name (as for `--near`) or `LAT,LON`.
- `--reset taken` (or `location`) goes back to the file's own metadata.
- Searches, sorting and `show` use the correction; `show` also shows the
  original value.

Tags and corrections:

- Are log records, so they survive `reindex` and travel with every copy or backup of
  the store.
- Are dropped when a file is removed.
- Are part of [store format 1](store-format.md).

## ocr

OCRs files never OCRed: scanned PDFs, and photos of documents. Their text is
kept in the store and searchable (see [metadata](metadata.md#ocr)).

```sh
castle ocr 6d941b40 a2c4                   # these files, photos too
castle find --mime application/pdf --no-text --hashes | castle ocr -
castle find --path receipts --kind image --hashes | castle ocr --images -
castle ocr --lang deu+eng 6d941b40
```

- `-` reads hashes from stdin, one per line, as `find --hashes` prints them.
  Photos among them only with `--images`; photos named on the command line
  always.
- `--lang`: tesseract languages [default: `ocr.languages`, else `eng`].
- Refused, and said why: files OCRed before (no re-OCR), PDFs with a text
  layer, types OCR does not read.
- A progress bar, then a line per file: text found, no text found, or failed.
- Exits non-zero if any file given was not OCRed.
- Runs without the store lock: other commands, and `serve`, go on meanwhile.
  Each result is kept under the exclusive lock, waiting for it. A file
  removed or OCRed by another command meanwhile is left alone.

## show, stats, dups

- `show HASH`: everything known about one blob (a hash prefix is enough).
- `stats`: sources, stored blobs, duplication, metadata coverage.
- `dups`: content ingested from more than one path, largest first (`--limit`, default 20).
- `dups --similar`: photos that look alike, though their bytes differ: resized,
  re-encoded or lightly edited copies. Largest groups first; in a group, the
  largest file first, with how many bits of its hash each one differs in.
  - `--threshold N` (0–16, default 8): bits of 64 that may differ. 4 finds
    re-encoded and resized copies, 10–12 also cropped or retouched ones, and
    more unrelated photos.
  - Grouping is transitive: in a chain of photos each like the next, the ends
    may be further apart.
  - Which photos have a hash: [metadata](metadata.md#similar-photos).

## JSON output

`find`, `show`, `stats`, `tags`, `dups` and `export` take `--json`, for
scripts and agents.

```sh
castle find --kind image --after 2019 --json | jq -r '.hits[].hash'
castle show 6d941b40 --json | jq .stored_at
```

- One JSON value on one line of stdout, and nothing else there. Notes such
  as `no matches` stay on stderr.
- Errors: a message on stderr, nothing on stdout, a non-zero exit.
- Same shapes as the web UI's API, so the two agree.
- `find --json` does not combine with `--paths`, `--hashes` or `--export`.
- Stability: fields may be added, but are not removed, renamed or retyped.
  Ignore fields you do not know.

| command           | prints                                                    |
|-------------------|-----------------------------------------------------------|
| `find`            | `{"hits": [hit], "truncated", "near_place"}`              |
| `show`            | one object: the blob's details (below)                    |
| `stats`           | one object: the numbers `stats` prints                    |
| `tags`            | `[{"tag", "count"}]`                                      |
| `dups`            | `[{"hash", "size", "copies", "sources": [source]}]`       |
| `dups --similar`  | groups: `[[photo]]`, largest file first in each           |
| `export`          | `{"to", "to_hex", "archive", "files": [file], "bytes"}`   |

- `find --json` gives all matches unless you pass `--limit`.
- `truncated`: more matched than `--limit`. `near_place`: the place a
  `--near` name resolved to, else `null`.
- A hit: `hash`, `size`, `kind`, `mime`, `first_seen` (Unix seconds of the
  first ingest), `taken_at`, `paths` (sorted), `paths_hex`, `tags`, `lat`, `lon`.
- A source: `device`, `path`, `path_hex`.
- A photo: `hash`, `size`, `mime`, `distance` (bits from the group's first),
  `sources`.
- `show`:
  - `hash`, `size`, `kind`, `mime`, `first_seen`, `camera` and `tags`.
  - `taken_at` and `taken_source`: `exif`, `metadata`, `filename` or `corrected`.
  - `lat`, `lon` and `location_corrected`.
  - `found`: what the file says, when corrected.
  - `sources`.
  - `text`: up to 20,000 characters, with `text_truncated`.
  - `name` and `name_hex`: the name `export` gives it.
  - `similar`: up to 12 photos.
  - `ocr`: `{"source": "pdf"|"image", "kept"}` or `null`.
  - `stored_at` and `stored_at_hex`: the blob's file in the store (not in
    the API).
- `export`:
  - `to`: the directory exported into; with `--folder`, the folder made (or
    added to) there, or the archive. `archive`: whether it is one.
  - A file: `hash`, `path` and `path_hex` (where it was written, or its name
    in the archive), `version` (the number of an older version, else
    `null`), `reused` (an identical file was already there).
  - `bytes`: the files' size together.
- Absent values are `null`, not left out, except the `_hex` fields.

### Paths that are not UTF-8

One rule for every path or name `X` (`path`, `paths`, `name`, `stored_at`,
`to`):

- `X` is text: valid UTF-8 as it is, each other byte as `\xNN`. That is
  ambiguous: a name may contain the four characters `\xE9` itself.
- `X_hex` is its exact bytes in lowercase hex, present only when `X` does not
  say them exactly. Without it, `X` is its text's UTF-8 bytes.
- `paths_hex` goes with the list `paths`, position by position, with `null`
  for paths that are exact. Present when some path in the hit needs it.
- How the store keeps them: [store](store.md#source-paths).

## remove

- Asks before deleting; `--yes` skips the question. Without a terminal it
  refuses unless you pass `--yes`.
- Details in [store](store.md#remove).

## replicate

`castle replicate TO` copies to the store at `TO` what it lacks of this one
(`--store`): log records, the blobs they name, kept OCR text.

- Creates `TO` if it is missing or an empty directory.
- Refuses `TO` if it is the source store, inside it, or holds it.
- Run it both ways to merge two stores, e.g. a laptop's and a backup drive's.
  Running it again copies nothing new.
- Blobs are hashed again as they are copied, so a corrupt source blob is an
  error, not a corrupt copy.
- Removals win: content removed in either store is removed in both, and is
  never brought back by replicating. Content ingested again with
  `--allow-removed` after a removal is copied.
- `--dry-run` reports what would be copied or deleted and writes nothing.
- The source is only read. Details in [store](store.md#replication).

### To another machine

`castle replicate HOST:PATH` (as for `scp`: `user@nas:castle`,
`laptop:/srv/castle`) replicates to a store on another machine, over SSH.

- Runs the system `ssh`, so `~/.ssh/config`, keys and agents apply. castle
  must be installed there; ssh does not read `~/.profile`, so give its path
  with `--remote-castle '~/.cargo/bin/castle'` if it is not on the default
  PATH (quoted, so that `~` is the home directory there, not here).
- A relative `PATH` (or `~/...`) is in the home directory there.
- Both ends must speak the same replication protocol; a castle there that is
  missing, too old or newer is an error, before anything is written.
- Everything is as for a local `TO`: castle there does the writing, into its
  own store, in the same order. Blobs are hashed again there, so one cut off
  or damaged on the way never gets in. An interrupted run is resumed by
  running it again: what arrived whole is not copied again.
- Never waits for a lock there: if a castle command is using that store, it
  fails at once (waiting could deadlock with a replicate the other way). Try
  again later.
- Progress bars from there are drawn here.
- castle there reads no config file, nor `CASTLE_CONFIG` or `CASTLE_STORE`:
  it gets the path explicitly, so a config there cannot redirect or break it
  (see [config](config.md#replicate-over-ssh)).
- Write `./a:b` for a local path with a colon before any slash, and an IPv6
  address in brackets: `user@[2001:db8::1]:castle`.

## service

`castle service install|uninstall|restart|status|open` runs `castle serve` in
the background, started at login: launchd on macOS, systemd on Linux. See
[web UI](web-ui.md#in-the-background).

## export, open

- `castle export HASH... -o DIR` (default: the current directory).
- Files get the name they were last ingested with, plus an extension detected
  from the content if the name had none, and their original mtime.
- A name that is not valid UTF-8 is recreated byte for byte. Where the
  filesystem refuses it (APFS), invalid bytes become `�`.
- Never overwrites. A different file with the same name gets a numbered name
  (shortened to fit the 255-byte limit); an identical one is reused.
- Permissions are those of new files in the destination (your umask applies).
- A blob named twice is exported once.
- `-o` ending in `.zip`, `.tar.gz` or `.tgz` is refused: archives are for
  [`--folder`](#--folder). End it in `/` for a directory of that name.
- `open` exports into a new private temp folder (cleaned up by the OS) and runs
  `open` (macOS) or `xdg-open`, failing if it reports an error. Set
  `CASTLE_OPENER` to use something else. The store is not locked meanwhile.
- It waits for the opener only, not for the app it starts, and prints only
  the opened paths on stdout. The opener gets no stdin; its output goes to
  stderr. An app it starts may keep writing to that stderr after castle exits,
  so a caller that captures stderr (`2>&1`) waits until the app quits.
- `castle serve` and `castle service open` run the opener the same way on the
  web UI's link; `serve` does not wait for it.
- `--json` prints what was exported (see [JSON output](#json-output)).

### --folder

`castle export --folder DEVICE:PATH [-o DIR|ARCHIVE]` recreates a folder as it
was ingested, with its subfolders, as the web UI's Folders view shows it.

```sh
castle export --folder laptop:/home/sam/Pictures/2019 -o ~/Desktop   # ~/Desktop/2019/...
castle export --folder /home/sam/taxes -o taxes.zip                   # one device: no DEVICE:
castle export --folder laptop:/home/sam/notes --all-versions -o notes.tar.gz
castle export --folder laptop:/home/sam/Pictures --kind image --after 2019 -o out
```

- `PATH` is a folder, absolute, as ingested, without `.` or `..` parts; a
  trailing `/` is optional.
  `DEVICE:` can be left out when the store has files from one device only.
- The export is rooted at the folder's own name: `--folder laptop:/a/b/baz -o
  DIR` writes `DIR/baz/...`. The device's root (`laptop:/`) is named after the
  device (`/` in its name as `_`; a device named `.` or `..` as `_` or `__`).
- Nothing is ever written outside the destination, and no archive entry
  leads outside the folder it is extracted into.
- Each path gets its current content (its latest ingest) under its own name,
  exactly: no extension is added.
- `--all-versions` also writes older contents, as `notes-v1.txt`,
  `notes-v2.txt`, ...: numbered oldest first by their first ingest at that
  path. The current content keeps the plain name and its number is not used,
  so numbers never change as new versions arrive.
- Each file gets its path's recorded mtime (of that version).
- Names that clash get a number: a path named like a version
  (`notes-v1 (1).txt`), or a file where a folder goes (the folder becomes
  `b (1)`). Names are shortened to 255 bytes, keeping any number.
- Paths with a `.` or `..` part are skipped, with a note.
- `find`'s filters narrow it: `--text QUERY` (the full-text query), `--path`,
  `--mime`, `--no-text`, `--kind`, `--after`, `--before`, `--tag`, `--near`,
  `--radius`. As in the Folders view, they test each path's current content,
  and `--path` matches the path itself. With `--all-versions`, a matching
  path brings all its versions along.
- Nothing matching is not an error: nothing is written.

Into a directory:

- As `export` writes files: exact bytes for names that are not UTF-8 (as text
  where the filesystem refuses them), never overwriting, permissions of new
  files.
- An existing folder is added to, and an identical file is reused, so running
  it again resumes an interrupted export. A file this export wrote is not
  reused for another path whose name leads to it (`README` and `readme` on a
  case-insensitive filesystem): that one gets a number.
- Prints each file's path on stdout, and a summary on stderr.

Into an archive, when `-o` ends in `.zip`, `.tar.gz` or `.tgz` (not `/`):

- The archive holds the same tree (`baz/...`). It is never replaced: an
  existing file is an error. A failed export deletes its archive; one cut off
  (Ctrl-C) leaves it behind, to delete.
- Files get mode 0644, folders 0755. Prints the archive's path on stdout.
- zip: images, videos, audio and archives are stored as they are; everything
  else is deflated. Zip64 where sizes need it, so any size works. Names are
  UTF-8: bytes that are not UTF-8 become `�`, and `\` and `:` (not allowed
  in zip names) become `_`; names that then clash get a number. Times are in
  UTC (the DOS time field, read by Windows, has no time zone; unzip and macOS
  read the extended Unix timestamp).
- zip entries are streamed (sizes after the data): unzip, macOS and Windows
  read them, but some streaming readers (Java's `ZipInputStream`) reject
  stored ones; use tar.gz there.
- tar.gz: names exactly as ingested, bytes that are not UTF-8 too (use it to
  keep such names). gzip at its fastest level, since photos and videos hardly
  compress. Times in whole seconds.

## Locking and read-only stores

- Commands that change the store (`ingest`, `remove`, `reindex`, `tag`, `untag`,
  `correct`) take an exclusive lock. `ocr` takes a shared one to check the
  files, none while OCR runs, and the exclusive one to keep each result. `replicate` takes a shared lock on the
  source and an exclusive one on the destination (only tried, not waited
  for, on another machine).
- Other CLI commands take a shared lock, open the index read-only and write
  nothing (`ingest --dry-run` and `replicate --dry-run` included). So they
  work on a read-only copy.
- A second castle process waits until the store is free.
- `castle locked -- <cmd>` holds a shared lock while `<cmd>` runs, holding off
  changes (see [backups](backups.md)). It needs a writable store.
- `castle serve` waits for the store at startup. Once running, a request that
  finds the store busy gets an error. A folder's zip download holds the lock
  only while working out its contents, not while it streams. Saving tags or corrections takes the exclusive lock,
  as does an OCR job keeping its result (it waits for it, up to 10 minutes).
- Exception: an index that is stale (from an older castle, or behind the log)
  is rebuilt first if the store is writable. On a read-only copy, or if the
  rebuild fails, an index that only lacks newer metadata or log records is
  used with a note; one whose tables changed cannot be read.
