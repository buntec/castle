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
| `tmp/` | No | In-progress copies; MAY be cleared under the exclusive lock |
| `index.sqlite` and others | No | Derived index; MAY be deleted and rebuilt at any time |

- `<hash>` is the unkeyed 256-bit BLAKE3 content hash formatted as 64 lowercase hex digits; `ab` and `cd` are its first two byte pairs.
- Blobs and logs are the source of truth. The index is not part of the format and is rebuilt if incompatible or absent.
- Working files (`index.sqlite*`, `index.rebuilding`, `castle-store.json.new`, `log/rewriting.tmp`, `log/*.jsonl.torn-<pid>-<secs>`, `.castle-write-test-*`) are not part of the format. Readers ignore unknown files outside `blobs/` and `log/*.jsonl`.
- Castle creates directories with mode `0700`, files `0600`, and blobs `0400`. Readers MUST NOT depend on file modes.

## Marker

`castle-store.json` is a JSON object with a single member, followed by a newline:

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

"Refuse" means: modify nothing, read no further files, and exit with an error.
Castle initializes new stores only in missing or empty directories.

### Prototype stores

Pre-format-1 builds wrote `{"castle_store": 1}` (before tags and corrections) or
`{"castle_store": 2}`. Their blobs and logs already conform to format 1, with
one legacy quirk readers MUST accept: capture timestamps containing `Z` followed
by an unsigned offset (e.g. `2019-06-14T12:30:00Z01:00`), preserved as-is
(writers never emit this form). Before first appending to a prototype store's
log, a writer MUST atomically replace `castle-store.json` with the format 1
marker (write `castle-store.json.new`, fsync, rename over `castle-store.json`,
fsync directory), after which pre-format-1 binaries refuse the store.

## Blobs

- Every blob's bytes MUST hash to its filename. Blobs are immutable.
- Writers stage each blob in `tmp/`, mark it read-only, fsync and re-hash it, link it into `blobs/`, and fsync new directory entries before appending its `ingest` record.
- A blob on disk without a corresponding `ingest` record (from a crash) is not live and is reported by `verify`.

## OCR text

- `ocr/ab/cd/<hash>` holds UTF-8 text extracted from blob `<hash>`. An empty file means OCR ran and found no text; absence means OCR has not run.
- Persisted as index input because OCR is slow to recompute, and deleted alongside its blob.
- Written atomically via `tmp/` (write, fsync, rename).

## Log

### Files

- `log/<name>.jsonl`, one per device. Readers load every regular file in `log/` ending in `.jsonl`, including `.jsonl` itself (empty device name from prototype builds).
- `<name>` encodes the device name's UTF-8 bytes keeping `A-Z`, `a-z`, `0-9`, `-`, `_`, and non-leading `.` verbatim, and percent-encoding all other bytes as uppercase `%XX`. Record semantics do not depend on which file holds a record; replication preserves the source filename.
- Files are UTF-8 with one JSON record per `\n`-terminated line. Writers emit nothing else; readers ignore empty or whitespace-only lines.

### Lines that cannot be read

- A trailing line lacking `\n` that is not a valid record represents an interrupted write: readers skip it with a warning, and writers move it to `<file>.torn-<pid>-<secs>` and truncate after the last `\n` before appending. If a non-`\n`-terminated last line *is* a valid record, readers accept it and writers append `\n`.
- Any other invalid line MUST abort reading with the file and line number. It indicates corruption or an unrecognized format; skipping it would yield a wrong index.

### Records

Each line is an RFC 8259 JSON object with a string `op` field. A record is valid
only if:

- `op` is one of the five operations below, containing only its listed members (each at most once, all required members present);
- every value has the specified type (integers are exact JSON numbers without fraction or exponent, within range);
- all operation-specific constraints pass.

Members may appear in any order; Castle writes them in the order listed below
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

- `path` encodes valid UTF-8 runs verbatim and every invalid byte as uppercase `\xNN` (matching Rust's `utf8_chunks`).
- `path_hex` MUST be present if and only if `path`'s UTF-8 bytes do not equal the raw path bytes. When present, it MUST be a non-empty even-length lowercase hex string whose decoded bytes format to `path`. Exact bytes are `path_hex` if present, otherwise `path`'s UTF-8 bytes.
- Prototype builds wrote some paths lossily (`U+FFFD`) without `path_hex`; readers accept them as-is.
- Writers always emit `mtime` (`null` if unknown) and emit `mtime_ns` when known (both may be negative before 1970; `mtime = floor(mtime_ns / 10^9)`). When both appear, `mtime_ns` is authoritative.
- `path_hex` and `mtime_ns` MUST be omitted when absent (never `null`).

#### `remove`: content was deleted for good

Order: `op, seq, hash, at`. Writes the tombstone for `hash`.

#### `tag` and `untag`

Order: `op, seq, hash, tag, at`

- `tag`: non-empty string with no leading/trailing whitespace, commas, or Unicode control characters (`Cc`), at most 1,600 bytes.
- Castle normalizes written tags to NFC with collapsed internal whitespace, max 100 characters. Readers MUST NOT enforce these stricter writer norms.
- Tag equality uses Unicode canonical caseless matching: `NFC(default_case_fold(NFD(tag)))` (so `Straße` and `STRASSE` match).

#### `correct`: capture time or location set by hand

Order: `op, seq, hash, field, value, at`. `value` is required; `null` clears the
correction and reverts to the file's own metadata.

| `field` | `value` |
|---------|---------|
| `taken_at` | Capture time string (below), or `null` |
| `location` | `{"lat": <number>, "lon": <number>}` (exact keys), or `null` |

- `lat` in `[-90, 90]`, `lon` in `[-180, 180]` (WGS 84 degrees).
- Capture time is the camera's local ISO 8601 timestamp in this exact grammar:

  ```text
  taken  = year [ "-" month [ "-" day [ "T" hh ":" mm ":" ss [ offset ] ] ] ]
  offset = "Z" | ( "+" | "-" ) oh ":" om
  ```

  `year` is 4 digits; all other components are 2 digits (`month` `01–12`, valid Gregorian `day`, `hh` `00–23`, `mm`/`ss` `00–59`, `oh` `00–14`, `om` `00–59`). Examples: `2019`, `2019-06`, `2019-06-14T12:30:00`, `2019-06-14T12:30:00+01:00`.

### Replay

Store state is defined by replaying all log records ordered by `(seq, at, filename bytewise, line number)`:

- Writers assign `seq = max_seq_across_all_logs + 1` under the exclusive lock (never `0`), so `seq` is unique across the store and strictly increasing within each file.
- Legacy records lacking `seq` default to `0` and replay first, ordered by `at`.

| Record | Effect |
|--------|--------|
| `ingest` | Marks content live, clears any tombstone, and records source `(device, exact path bytes)` with `size`, `mtime`, and `at` |
| `remove` | Marks content not live, clears its sources, tags, and corrections, and records a tombstone with `at` |
| `tag` | If live and no tag with the same key exists, adds the tag with this spelling |
| `untag` | If live, removes any tag with the same key |
| `correct` | If live, sets `field` to `value` (or clears it if `null`) |

- `tag`, `untag`, and `correct` records for non-live hashes are no-ops.
- Live hashes MUST exist in `blobs/`; tombstoned hashes MUST NOT.
- Re-ingesting a tombstoned hash is refused unless explicitly requested, in which case a new `ingest` follows the `remove`.

### Rewriting the log

Logs are strictly append-only except when scrubbing removed content:

- After appending a `remove`, Castle strips every record for that hash replaying before its latest `remove` (ingests, tags, corrections, earlier removals) plus torn lines mentioning it.
- All remaining lines are preserved byte for byte. Modified files are written to `log/rewriting.tmp`, fsynced, and renamed over the original.
- Replaying the rewritten log produces the exact same state.

### Identity

Two records are identical if all members match apart from `seq` (treating absent
`mtime` as `null`). Replication uses this equality to skip records a destination
already has while assigning local sequence numbers.

## Lock

- `lock` is an empty file locked via advisory `flock` (exclusive for writes, shared for reads).
- Readers encountering a store without `lock` MAY read unlocked and MUST NOT create `lock`.

## Changing the format

Any change to this specification—new record types, fields, `correct` fields,
value forms, hash algorithms, or meaningful layout changes—requires a new format
version. Format 1 readers reject unknown fields so no data is silently misread
or dropped during replication.

Introducing format 2:

1. Bump `store::FORMAT` so new markers read `{"castle_store_format": 2}`.
2. Keep reading format 1 stores, upgrading a store's marker to format 2 only before first writing a format-2-only feature so unchanged stores remain readable by format 1 binaries.
3. Document format 2 (here or in `docs/store-format-2.md`) and add a `testdata/store-v2` fixture without modifying `testdata/store-v1` or its tests.
