# Store format 1

The formal on-disk specification of a Castle store. Future Castle versions will
continue reading format 1 stores, and this version refuses any unknown format
rather than guessing. For operational details, see [Store](store.md).

`testdata/store-v1` is a format 1 fixture with synthetic files.
`src/format_tests.rs` verifies reading, replaying, rebuilding, verifying, and
byte-for-byte record serialization against it.

The key words MUST, MUST NOT, and MAY are interpreted as in RFC 2119.

## Layout

| Path | Normative | Purpose |
|------|-----------|---------|
| `castle-store.json` | Yes | Store marker and format version |
| `blobs/ab/cd/<hash>` | Yes | Immutable content files, addressed by hash |
| `log/*.jsonl` | Yes | Append-only event logs, one file per device |
| `ocr/ab/cd/<hash>` | Yes | Saved OCR text for a blob |
| `lock` | Yes | Advisory lock file shared across Castle processes |
| `tmp/` | No | In-progress copies; MAY be deleted under the exclusive lock |
| `index.sqlite` and others | No | Derived; each Castle MAY delete and rebuild them |

- `<hash>` is the unkeyed 256-bit BLAKE3 content hash as 64 lowercase hex
  digits. `ab` and `cd` are its first and second pair of digits.
- Blobs and logs are the source of truth. The index is not part of the format:
  a Castle rebuilds an index it did not build.
- Working files (`index.sqlite*`, `index.rebuilding`, `castle-store.json.new`,
  `log/rewriting.tmp`, `log/*.jsonl.torn-<pid>-<secs>`, `.castle-write-test-*`)
  are not part of the format. Readers ignore unknown files outside `blobs/` and
  `log/*.jsonl`.
- Castle creates directories with mode `0700`, files `0600`, and blobs `0400`.
  Readers MUST NOT rely on file modes.

## Marker

`castle-store.json` is a JSON object with exactly one member, followed by a
newline:

```json
{"castle_store_format": 1}
```

A format 1 reader behaves as follows:

| Marker | Reader MUST |
|--------|-------------|
| `castle_store_format` is `1` | Read the store as format 1 |
| `castle_store_format` is an integer `> 1` | Refuse the store (written by a newer version) |
| `{"castle_store": 1}` or `{"castle_store": 2}` | Read as format 1 (prototype store; see below) |
| Anything else, or missing | Refuse the directory (not a Castle store) |

"Refuse" means: modify nothing, read nothing else, and exit with an error.
Castle creates a store only in a missing or empty directory.

### Prototype stores

Pre-format-1 builds wrote `{"castle_store": 1}` (no tags or corrections) or
`{"castle_store": 2}`. Their blobs and logs already conform to format 1, with
one legacy exception readers MUST accept: a capture time containing `Z` followed
by an unsigned offset (`2019-06-14T12:30:00Z01:00`), kept as-is (writers never
emit it). Before a writer first appends to such a store's log, it MUST replace
`castle-store.json` atomically with the format 1 marker (write
`castle-store.json.new`, fsync, rename over `castle-store.json`, fsync the
directory), after which pre-format-1 binaries refuse the store.

## Blobs

- A blob's content MUST hash to its name. Blobs never change.
- Writers copy each blob to `tmp/`, mark it read-only, fsync and re-hash it,
  link it into `blobs/`, and fsync new directory entries before writing its
  `ingest` record.
- A blob without an `ingest` record (from a crash) is not live; `verify` reports
  it.

## OCR text

- `ocr/ab/cd/<hash>` holds UTF-8 text OCR extracted from blob `<hash>`. An empty
  file means OCR ran and found no text; absence means OCR has not run.
- Persisted as index input because OCR is slow to redo, and deleted with its
  blob.
- Written atomically via `tmp/` (write, fsync, rename).

## Log

### Files

- `log/<name>.jsonl`, one per device. Readers read every regular file in `log/`
  ending in `.jsonl`, including `.jsonl` itself (an empty device name from
  prototype builds).
- `<name>` encodes the device name's UTF-8 bytes keeping `A-Z`, `a-z`, `0-9`,
  `-`, `_`, and non-leading `.` verbatim, and every other byte as uppercase
  `%XX`. Which file holds a record does not change its meaning; replication
  copies records into the file of the same name.
- Files are UTF-8 with one JSON record per `\n`-terminated line. Writers write
  nothing else; readers skip empty or whitespace-only lines.

### Lines that cannot be read

- A last line lacking `\n` that is not a valid record is an interrupted write:
  readers skip it with a warning, and writers move it to
  `<file>.torn-<pid>-<secs>` and truncate after the last `\n` before appending.
  A last line without `\n` that is a valid record counts as a record; writers
  add the `\n`.
- Any other invalid line MUST stop reading with its file and line number. It
  indicates damage or an unknown format; skipping it would build a wrong index.

### Records

Each line is an RFC 8259 JSON object with a string `op` member. A record is
valid only if:

- `op` is one of the five below, containing only its listed members (each at
  most once, every required member present);
- every value has the specified type (integers are JSON numbers without fraction
  or exponent, within range);
- all kind-specific checks hold.

Members may appear in any order. Castle writes them in the order listed below
without whitespace.

Common members:

| Member | Type | Required | Meaning |
|--------|------|----------|---------|
| `seq` | integer (`u64`) | No | Sequence number (absent = `0`; see [Replay](#replay)) |
| `hash` | 64 lowercase hex digits | Yes | Target content hash |
| `at` | integer (`i64`) | Yes | Write timestamp (Unix seconds, UTC) |

#### `ingest`: a file was stored

Order: `op, seq, hash, size, device, path, path_hex, mtime, mtime_ns, at`

| Member | Type | Required | Meaning |
|--------|------|----------|---------|
| `size` | integer (`u64`) | Yes | File size in bytes |
| `device` | string | Yes | Source device (hostname or `ingest --device`) |
| `path` | string | Yes | Display path text (see below) |
| `path_hex` | string | No | Exact path bytes in lowercase hex, if `path` is not exact |
| `mtime` | integer (`i64`) or `null` | No | File modification time (whole Unix seconds) |
| `mtime_ns` | integer (`i64`) | No | File modification time (Unix nanoseconds) |

Source path and timestamp rules:

- `path` encodes valid UTF-8 runs verbatim and every invalid byte as uppercase
  `\xNN` (matching Rust's `utf8_chunks`).
- `path_hex` MUST be present if and only if `path`'s UTF-8 bytes do not equal
  the raw path bytes. When present, it MUST be a non-empty even-length lowercase
  hex string whose decoded bytes format to `path`. Exact bytes are `path_hex` if
  present, otherwise `path`'s UTF-8 bytes.
- Prototype builds wrote some paths lossily (`U+FFFD`) without `path_hex`;
  readers accept them as-is.
- Writers always emit `mtime` (`null` if unknown) and emit `mtime_ns` when
  known. Both are negative before 1970; `mtime` is `mtime_ns` divided by 10^9,
  rounded down. When both appear, `mtime_ns` counts.
- `path_hex` and `mtime_ns` MUST be omitted when absent (never `null`).

#### `remove`: content was deleted for good

Order: `op, seq, hash, at`. Writes the tombstone for `hash`.

#### `tag` and `untag`

Order: `op, seq, hash, tag, at`

- `tag`: non-empty string with no leading/trailing whitespace, commas, or
  Unicode control characters (`Cc`), at most 1,600 bytes.
- Castle normalizes written tags to NFC with collapsed internal whitespace, at
  most 100 characters. Readers MUST NOT require this.
- Tag equality uses Unicode canonical caseless matching:
  `NFC(default_case_fold(NFD(tag)))` (`Straße` and `STRASSE` are one tag).

#### `correct`: capture time or location set by hand

Order: `op, seq, hash, field, value, at`. `value` is required; `null` clears the
correction so the file's own metadata counts again.

| `field` | `value` |
|---------|---------|
| `taken_at` | Capture time string (below), or `null` |
| `location` | `{"lat": <number>, "lon": <number>}` (exact keys), or `null` |

- `lat` in `[-90, 90]`, `lon` in `[-180, 180]` (WGS 84 degrees).
- Capture time is the camera's local ISO 8601 timestamp in this exact grammar
  (Castle accepts other forms as user input, but logs only this one):

  ```text
  taken  = year [ "-" month [ "-" day [ "T" hh ":" mm ":" ss [ offset ] ] ] ]
  offset = "Z" | ( "+" | "-" ) oh ":" om
  ```

  `year` is 4 digits; all other components are 2 digits (`month` `01-12`, valid
  Gregorian `day`, `hh` `00-23`, `mm`/`ss` `00-59`, `oh` `00-14`, `om` `00-59`).
  Examples: `2019`, `2019-06`, `2019-06-14T12:30:00`,
  `2019-06-14T12:30:00+01:00`.

### Replay

Store state is what replaying all log records in order gives, ordered by
`(seq, at, filename bytewise, line number)`:

- Writers assign `seq = max_seq_across_all_logs + 1` under the exclusive lock
  (never `0`), so `seq` values are unique in a store and increase within each
  file.
- Legacy records without `seq` read as `0` and replay first, ordered by `at`.

| Record | Effect |
|--------|--------|
| `ingest` | Marks content live, clears any tombstone, and records source `(device, exact path bytes)` with `size`, `mtime`, and `at` |
| `remove` | Marks content not live, clears its sources, tags, and corrections, and records a tombstone with `at` |
| `tag` | If live and no tag with the same key exists, adds the tag with this spelling |
| `untag` | If live, removes any tag with the same key |
| `correct` | If live, sets `field` to `value` (or clears it if `null`) |

- `tag`, `untag`, and `correct` records for non-live hashes change nothing.
- Live hashes MUST exist in `blobs/`; tombstoned hashes MUST NOT.
- Re-ingesting a tombstoned hash is refused unless asked for, in which case a
  new `ingest` follows the `remove`.

### Rewriting the log

Logs are strictly append-only except when scrubbing removed content:

- After appending a `remove`, Castle drops every record for that hash replaying
  before its last `remove` (ingests, tags, corrections, earlier removals) plus
  incomplete lines mentioning it.
- All other lines stay byte for byte. Changed files are written to
  `log/rewriting.tmp`, fsynced, and renamed over the original.
- Replaying the rewritten log gives the exact same state.

### Identity

Two records are the same if all members match apart from `seq` (treating absent
`mtime` as `null`). Replication uses this to copy missing records while
assigning local sequence numbers.

## Lock

- `lock` is an empty file. Every Castle command holds an advisory lock on it
  (`flock`): exclusive to change anything in the store, shared to read.
- A reader that finds no `lock` file MAY read without a lock (a store no Castle
  has written to since locks existed). Readers MUST NOT create it.

## Changing the format

Any change to this specification (new record kinds, members, `correct` fields,
value forms, hashes, or meaningful layout changes) requires a new format
version. Records cannot gain members that older readers ignore: a format 1
reader refuses records with unknown members, so nothing is misread or lost when
replicating.

For format 2:

1. Bump `store::FORMAT` so new markers read `{"castle_store_format": 2}`.
2. Keep reading format 1 stores, upgrading a store's marker to format 2 (as for
   prototype stores) only before first writing something format 1 lacks, so
   unchanged stores stay readable by format 1 binaries.
3. Add `docs/store-format-2.md` (or a section here) and a `testdata/store-v2`
   fixture without modifying `testdata/store-v1` or its tests.
