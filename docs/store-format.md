# Store format 1

The on-disk format of a castle store. Castle commits to it: every later castle
reads a format 1 store, and this castle refuses any other format instead of
guessing. [Store](store.md) explains how castle uses it; this page says what
the bytes are.

`testdata/store-v1` is a format 1 store with made-up content. The tests in
`src/format_tests.rs` read, replay, rebuild and verify it, and check that
castle writes each of its records byte for byte as it is there.

The key words MUST, MUST NOT and MAY are as in RFC 2119.

## Layout

| path                     | part of the format | what                                         |
|--------------------------|--------------------|----------------------------------------------|
| `castle-store.json`      | yes                | the marker: says this is a store, and its format |
| `blobs/ab/cd/<hash>`     | yes                | the files, by content hash                   |
| `log/*.jsonl`            | yes                | the log: one file per device                 |
| `ocr/ab/cd/<hash>`       | yes                | text OCR found in a blob                     |
| `lock`                   | yes                | the lock castles agree on                    |
| `tmp/`                   | no                 | copies in progress; anything in it MAY be deleted under the exclusive lock |
| `index.sqlite` and others | no                | derived; each castle MAY delete and rebuild them |

- `<hash>` is the BLAKE3 hash (default, unkeyed, 256 bits) of the content,
  as 64 lowercase hex digits. `ab` and `cd` are its first and second pair of
  digits.
- The blobs and the log are the source of truth. The index is not part of the
  format: a castle rebuilds an index it did not build.
- Files a castle uses while it works (`index.sqlite*`, `index.rebuilding`,
  `castle-store.json.new`, `log/rewriting.tmp`, `log/*.jsonl.torn-<pid>-<secs>`,
  `.castle-write-test-*`) are not part of the format either. Readers ignore
  files they do not know, outside `blobs/` and `log/*.jsonl`.
- Directories are mode 0700, files 0600, blobs 0400. Readers MUST NOT rely on
  modes.

## Marker

`castle-store.json` is a JSON object with exactly one member. Castle writes:

```json
{"castle_store_format": 1}
```

followed by a newline. A reader of format 1:

| marker                                   | reader MUST                            |
|------------------------------------------|----------------------------------------|
| `castle_store_format` is 1               | read the store as specified here       |
| `castle_store_format` is an integer > 1  | refuse the store: a newer castle wrote it |
| `{"castle_store": 1}` or `{"castle_store": 2}` | read it as format 1 (a prototype store, see below) |
| anything else, or no marker              | refuse the directory: it is not a store |

"Refuse" means: change nothing, read nothing else, exit with an error.
Castle creates a store only in a missing or empty directory, so it never
writes into a directory that is not a store.

### Prototype stores

Castle before format 1 wrote `{"castle_store": 1}` (no tags or corrections)
or `{"castle_store": 2}`. Their blobs and logs are format 1 already, with one
exception that readers MUST accept: a capture time with `Z` followed by an
unsigned offset (`2019-06-14T12:30:00Z01:00`), kept as it is. Writers never
write it. Before a
castle first appends to the log of such a store, it MUST replace the marker
with the format 1 marker (write `castle-store.json.new`, sync it, rename it
over the marker, sync the directory). From then on, castles from before
format 1 refuse the store ("not a valid castle store marker").

## Blobs

- A blob's content MUST hash to its name. Blobs never change.
- A blob is written to `tmp/`, made read-only, synced and hashed again, then
  linked to its path; the new directory entries are synced. Only then is its
  `ingest` record written.
- A blob without an `ingest` record (a crash in between) is not live: `verify`
  reports it.

## OCR text

- `ocr/ab/cd/<hash>` is the text OCR found in the blob `<hash>`, UTF-8.
  Empty means OCR ran and found none. Missing means it never ran.
- It is kept because OCR is slow to redo; it is input to the index like the
  blob itself. It is deleted with its blob.
- Written to `tmp/`, synced, renamed into place.

## Log

### Files

- `log/<name>.jsonl`, one per device. Readers read every regular file in
  `log/` whose name ends in `.jsonl`, `.jsonl` itself included (an empty
  device name, from prototype castles).
- `<name>` is the device name's UTF-8 bytes with `A-Z a-z 0-9 - _` kept, `.`
  kept except as the first byte, and every other byte as `%XX` (uppercase
  hex). Which file a record is in does not change what it means; replication
  copies a record into the file of the same name.
- A file is UTF-8 text: one record per line, each line ending in `\n`.
  Writers write nothing else. Readers skip lines that are empty or white
  space only.

### Lines that cannot be read

- The last line of a file, if it has no `\n` and is not a valid record, is
  an incomplete write. Readers skip it (and warn). Before appending, a writer
  moves it to `<file>.torn-<pid>-<secs>` and truncates the file after the
  last `\n`. A last line without `\n` that is a valid record is a record; a
  writer adds the `\n`.
- Any other line that is not a valid record MUST stop the reader with its
  file and line number. It is damage, or a record of a format the reader
  does not know; skipping it would build a wrong index.

### Records

Each line is a JSON object (RFC 8259) with a string member `op`. A record is
valid only if:

- `op` is one of the five below, and the object has only the members listed
  for it, each at most once, every required one present;
- every value has the type given; integers are JSON numbers without fraction
  or exponent, in range;
- the checks of its kind hold.

Members may be in any order. Castle writes them in the order listed, with
no white space (see the fixture).

Common members:

| member | type          | required | meaning                                            |
|--------|---------------|----------|----------------------------------------------------|
| `seq`  | integer (u64) | no       | sequence number; absent means 0, see [replay](#replay) |
| `hash` | 64 lowercase hex digits | yes | the content the record is about          |
| `at`   | integer (i64) | yes      | when it was written: seconds since 1970-01-01 UTC  |

#### `ingest`: a file was stored

`op, seq, hash, size, device, path, path_hex, mtime, mtime_ns, at`

| member     | type            | required | meaning                                   |
|------------|-----------------|----------|-------------------------------------------|
| `size`     | integer (u64)   | yes      | the file's size in bytes                  |
| `device`   | string          | yes      | the device it was on (castle: the hostname, or `ingest --device`) |
| `path`     | string          | yes      | its path, as text (below)                 |
| `path_hex` | string          | no       | its path's exact bytes, if `path` is not  |
| `mtime`    | integer (i64) or null | no | its modification time, whole seconds since the epoch |
| `mtime_ns` | integer (i64)   | no       | the same in nanoseconds since the epoch   |

Source paths:

- `path` is the path's bytes as text: each run of valid UTF-8 as it is, each
  other byte as `\xNN` (uppercase hex). This is how Rust's `utf8_chunks`
  splits bytes.
- `path_hex` is present exactly when `path`'s UTF-8 bytes are not the path's
  bytes; a record with a `path_hex` that `path` already says is invalid.
  `path_hex` is the bytes as lowercase hex, an even number of digits, not
  empty, and `path` MUST be their text as above. The exact bytes are
  `path_hex` if present, else `path`'s UTF-8 bytes.
- Prototype castles wrote some paths lossily (`U+FFFD` for invalid bytes)
  and without `path_hex`. They are read as they are.
- Writers always write `mtime` (null if unknown) and write `mtime_ns` when
  known. Both are negative before 1970; `mtime` is `mtime_ns` divided by
  10⁹, rounded down. Where both are given, `mtime_ns` counts.
- `path_hex` and `mtime_ns` are left out when there is none; they MUST NOT be
  null.

#### `remove`: content was deleted for good

`op, seq, hash, at`. The tombstone of `hash`.

#### `tag` and `untag`

`op, seq, hash, tag, at`

- `tag`: a non-empty string without leading or trailing white space, commas
  or control characters (Unicode `Cc`), at most 1600 bytes.
- Castle writes tags in NFC, with inner white space runs made one space, at
  most 100 characters. Readers MUST NOT require this.
- Two tags are the same if their keys are: NFC of the default case folding
  of NFD (Unicode canonical caseless match). `Straße` and `STRASSE` are one
  tag.

#### `correct`: capture time or location set by hand

`op, seq, hash, field, value, at`. `value` is required; null undoes the
correction, so the file's own metadata counts again.

| `field`    | `value`                                                     |
|------------|-------------------------------------------------------------|
| `taken_at` | a capture time (below), or null                             |
| `location` | `{"lat": <number>, "lon": <number>}` (exactly these members), or null |

- `lat` is in [-90, 90], `lon` in [-180, 180], degrees (WGS 84).
- A capture time is the camera's local time, as ISO 8601, in exactly this
  form (castle reads other forms from people, but logs only this one):

  ```text
  taken  = year [ "-" month [ "-" day [ "T" hh ":" mm ":" ss [ offset ] ] ] ]
  offset = "Z" | ( "+" | "-" ) oh ":" om
  ```

  `year` is 4 digits; every other part is 2 digits. `month` 01–12; `day` valid
  for the month (Gregorian leap years); `hh` 00–23, `mm` and `ss` 00–59; `oh`
  00–14, `om` 00–59. Examples: `2019`, `2019-06`, `2019-06-14T12:30:00`,
  `2019-06-14T12:30:00+01:00`.

### Replay

The state of a store is what replaying all records in order gives.

Order: by `seq`, then `at`, then file name (bytewise), then line number.

- Writers assign `seq` under the exclusive lock: one more than the highest
  `seq` in any log file. So `seq` values are unique in a store and increase
  within each file. Writers never write 0.
- Records without `seq` (from prototype castles, read as 0) replay first, by
  `at`.

Meaning, record by record:

| record   | effect                                                              |
|----------|---------------------------------------------------------------------|
| `ingest` | the content is live, and has this source: (`device`, exact path bytes) with `size`, `mtime`, `at`; its tombstone, if any, is gone |
| `remove` | the content is not live; its sources, tags and corrections are gone; it has a tombstone (with `at`) |
| `tag`    | if the content is live and has no tag with the same key: it gets this tag, spelt so |
| `untag`  | if the content is live: the tag with the same key is gone           |
| `correct`| if the content is live: `field` is set to `value`, or unset if null |

- A `tag`, `untag` or `correct` record of content that is not live changes
  nothing.
- Live content's blob MUST be in `blobs/`; a tombstoned blob MUST NOT be.
- Ingesting content with a tombstone is refused unless asked for; then a new
  `ingest` follows the `remove`.

### Rewriting the log

The log is appended to, with one exception: removed content's history.

- After a `remove`, castle drops every record of that hash that replays
  before its last `remove` (ingests, so its source paths, and tags,
  corrections, earlier removals), and incomplete lines that mention it.
- Every other line is kept byte for byte. A changed file is written to
  `log/rewriting.tmp`, synced and renamed over the original.
- Replay gives the same state without the dropped records.

### Identity

Two records are the same if they are equal apart from `seq` (an absent
`mtime` counts as null). Replication copies records a store lacks by
this and numbers them itself.

## Lock

- `lock` is an empty file. Every castle command holds an advisory lock on it
  (`flock`): exclusive to change anything in the store, shared to read.
- A reader that finds no `lock` file MAY read without a lock (a store no
  castle has written to since locks existed). Readers MUST NOT create it.

## Changing the format

Anything that changes what this page says is a new format: new record kinds,
members, `field`s or value forms, other hashes, other layouts or files that
carry meaning. Records cannot gain members that older readers ignore: a
reader of format 1 refuses records with members it does not know, so nothing
is misread or lost when it copies a record.

For format 2:

1. Raise `store::FORMAT`; the marker is `{"castle_store_format": 2}`.
2. Castle keeps reading format 1 stores, and writes the format 2 marker (as
   for prototype stores) only before it first writes something format 1
   lacks. A store that never needs format 2 stays readable by older castles.
3. Add a `docs/store-format-2.md` (or a section here) and a `testdata/store-v2`
   fixture. `testdata/store-v1` and its tests stay as they are.
