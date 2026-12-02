# Store

How Castle manages its store directory. For the exact on-disk specification,
see [Store format 1](store-format.md).

## Layout

```text
castle-store.json      marker: {"castle_store_format": 1}; Castle refuses other directories
lock                   advisory lock held by every command (exclusive for writes)
blobs/ab/cd/<blake3>   immutable, read-only files named by their BLAKE3 content hash
log/<device>.jsonl     append-only records: ingest (path, size, mtime), remove, tag, untag, correct
ocr/ab/cd/<blake3>     saved OCR text for scans and photos (derived, expensive to recompute)
index.sqlite           SQLite index derived from blobs + log; rebuilt by `castle reindex`
tmp/                   staging directory for files being ingested
```

- Blobs and logs are the source of truth; everything else is derived.
- Permissions are owner-only: directories `0700`, files `0600`, blobs `0400`.
- Both the index and log contain filenames and extracted file text.
- Each device appends to its own log file named after its hostname (or `ingest --device`).
- Stores with a newer format version are refused cleanly rather than misread.
- Pre-format-1 stores (`{"castle_store": 1}` or `2`) are readable as-is and upgraded to the format 1 marker before Castle's first log write (older binaries then refuse them).

## Source paths

Unix paths are arbitrary byte sequences and need not be valid UTF-8. Castle
preserves exact bytes everywhere:

| Location | Representation |
|----------|----------------|
| Log `path` | Text: valid UTF-8 verbatim, invalid bytes as `\xNN` |
| Log `path_hex` | Exact bytes in lowercase hex (omitted if `path` is already exact) |
| Index `provenance` | `path` (display text) and `raw` (exact bytes, primary key) |
| `--json` / Web API | `path`, plus `path_hex` only when `path` is not exact ([details](commands.md#paths-that-are-not-utf-8)) |

- Skipping unchanged files, `verify`, and `export` all operate on exact bytes.
- Legacy records from older builds store only a lossy `path` (`U+FFFD`); re-ingesting those files hashes them again and logs their exact path bytes.

## Ingesting a file, step by step

1. Copy the file into `tmp/`, mark it read-only (`0400`), fsync it, re-hash it, and link it into `blobs/`. Every newly created parent directory is fsynced as well.
2. Check file size and mtime before and after copying; if the source changed mid-copy, fail rather than logging mismatched metadata.
3. Read files sequentially rather than memory-mapping them, so truncated files or failing disks return I/O errors instead of crashing with `SIGBUS`.
4. Append and fsync the log record, then update `index.sqlite`. Log syncs and index commits batch every 5,000 files.

On macOS, durability requires `F_FULLFSYNC`, which flushes the entire drive
cache. Threads syncing concurrently share a single flush (`src/fsync.rs`) on
local APFS and HFS+ volumes so ingest workers do not serialize on redundant
flushes. Network and FUSE filesystems sync each file individually.

Crash safety:

- At worst, a crash leaves an unlogged blob in `blobs/`, which `castle verify` reports.
- `index.sqlite` tracks the last applied log sequence number (`log_state`); if an index update is interrupted, the next command rebuilds it automatically.
- A torn log line at the end of a file is moved aside before the next write (or completed if only its trailing newline was missing).

## OCR on demand

How `castle ocr` and web UI OCR jobs update the store (see [OCR](metadata.md#ocr)):

- OCR runs without holding the store lock: blobs are immutable and pages pipe directly to Tesseract without temporary files.
- Saving a result acquires the exclusive lock, writes `ocr/ab/cd/<hash>` via `tmp/` (write, fsync, rename, fsync parent), and updates the index text to match what `reindex` produces.
- If the target was removed or OCRed concurrently, the result is discarded.
- A crash between writing `ocr/` and updating the index leaves saved text unindexed until the next `castle reindex`.
- Only files without existing `ocr/` entries can be OCRed, because replication copies OCR text only where absent.

## Log replay

- Every record gets a monotonically increasing sequence number under the exclusive store lock across all device logs. Rebuilds replay in sequence order.
- Legacy records without sequence numbers replay first, ordered by timestamp.
- Any unreadable non-trailing line is treated as corruption, not an interrupted write. Commands reading the log abort with the file, line number, and recovery instructions (see [A damaged log](backups.md#a-damaged-log)) while leaving the existing index intact. Even read-only commands (`find`, `serve`) check the tail of the log and fail if the last line is damaged.

## reindex

- Scrubs log history of previously removed content (from older versions that retained it), while preserving content later re-ingested with `--allow-removed`.
- Builds a fresh index beside the old one and swaps it into place atomically, ensuring deleted rows cannot linger in SQLite free pages.
- Runs automatically if the index is missing or from a different schema version.
- Fails if any logged blob is missing or unreadable, keeping the previous index if it was still current.

## verify

Checks the store directly against the log:

- Damaged log lines, with file and line number (if any exist, verification stops since further checks require a valid log)
- Logged blobs missing from disk
- Blobs on disk with no log entry
- Removed blobs still present on disk
- Removed content whose pre-removal history (paths, tags) still appears in the log (cleaned up by `reindex`)
- Mismatches between `index.sqlite` and the log (blobs, sources, tombstones, tags, corrections)
- Stray files inside `blobs/` outside expected hash paths

`verify --full` additionally re-hashes every blob, distinguishing I/O read errors
from hash mismatches.

## remove

- Appends a tombstone record before deleting anything, so `reindex` never revives the content.
- Deletes the blob and its saved OCR text.
- Blocks future ingests of the same hash unless `--allow-removed` is passed.
- Also accepts hashes of unlogged blobs on disk (cleaning up `verify` findings after interrupted ingests or removals) without writing a tombstone, so the file can still be ingested later.
- Rewrites log files atomically before deleting the blob, stripping all pre-removal ingests (source paths), tags, corrections, earlier removals, and torn lines referencing that hash while leaving only the tombstone. An interrupted removal leaves the blob on disk so `verify` detects it and re-running `remove` finishes cleanup.
- Uses SQLite `secure_delete` (including FTS5) to overwrite deleted index rows, and deletes any abandoned `index.sqlite.new`.
- Cannot erase data retained by the filesystem, SSD wear-leveling, or external backups. See [Removing content from backups](backups.md#removing-content-from-backups).

## Replication

How `castle replicate TO` synchronizes stores (see [`replicate`](commands.md#replicate)):

- Records are matched by content equality ignoring `seq`; each store assigns its own sequence numbers.
- Missing records are appended to the matching device log in source replay order.
- Pre-removal history from older stores is never copied.
- Records for content tombstoned in `TO` are skipped unless they follow a tombstone `TO` holds (either its own if shared, or a newer one being copied), ensuring only content re-ingested with `--allow-removed` returns.
- Tombstones are always propagated. Copying a tombstone into `TO` deletes the blob and scrubs its history just like `remove`.
- Missing blobs referenced by `TO`'s existing log are restored if present in the source.
- Write order mirrors ingest: copy, fsync, re-hash, and link blobs (plus OCR text), then append and fsync log records, then update the index incrementally to match `reindex`.
- New `ocr/` files for blobs `TO` already holds are indexed and copied on subsequent runs.
- Crash recovery is idempotent: re-running finishes any unrecorded blobs, pending OCR copies, or unlinked tombstoned blobs.
- Verifies the source has every blob its log references before writing anything to `TO`.
- Conflicting concurrent edits to the same blob in both stores (e.g. tagging in one and untagging in the other) replay in each store's local receive order and can diverge; resolve by re-applying the desired edit in one store and replicating.
- Local two-store locking acquires locks in canonical path order to prevent deadlocks during simultaneous bidirectional replication.

### Over SSH

`castle replicate HOST:PATH` runs `ssh -T HOST castle replicate-receive PATH`
(`src/remote.rs`):

- Exchanges newline-delimited JSON control messages on stdin/stdout, streaming raw blob payloads after size headers in batches (no per-blob round trips).
- Forwards remote stderr locally, rendering `\x01castle-progress` updates as local progress bars.
- Handshakes protocol version, Castle version, and source store format upfront; incompatible versions or unsupported formats fail before writing.
- Streams each blob into remote `tmp/` and verifies its hash before linking; log records are written only after all blobs succeed.
- Validates all received log records, device log filenames, and requested hashes on both sides.
- Passes `-T` to `ssh` to disable PTY allocation (which would corrupt binary framing) regardless of `~/.ssh/config`.
- Holds a shared lock on the source for the full transfer and uses a non-blocking exclusive lock attempt on the destination to prevent deadlocks if two machines replicate to each other concurrently.

## Index tables

| Table | Contents |
|-------|----------|
| `blobs` | One row per live blob: hash, size, sniffed MIME type, kind |
| `provenance` | Every `(device, path)` source: size, mtime, ingest timestamp |
| `removed` | Tombstones for removed hashes |
| `media` | Capture time, GPS, and camera from EXIF (photos) and `ffprobe` (videos) |
| `phash` | 64-bit perceptual hashes of photos for `dups --similar` |
| `tags` | Active tags per blob, replayed from the log |
| `corrections` | Manual capture time and location overrides from the log |
| `text_fts` | SQLite FTS5 index over text, PDFs, DjVu, and OCRed photos (first 1 MiB per blob) |
| `log_state` | Highest applied log sequence number (behind log triggers rebuild) |
