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
- The log and index contain filenames; the index (and `ocr/`) also holds
  extracted file text.
- Each device writes its own log file, named after its hostname (or
  `ingest --device`).
- Stores with a newer format version are refused cleanly rather than misread.
- Pre-format-1 stores (`{"castle_store": 1}` or `2`) are readable as-is and
  upgraded to the format 1 marker before Castle first writes to their log (older
  versions then refuse them).

## Source paths

Unix paths are arbitrary byte sequences and need not be valid UTF-8. Castle
preserves exact bytes everywhere:

| Location | Representation |
|----------|----------------|
| Log `path` | Text: valid UTF-8 verbatim, invalid bytes as `\xNN` |
| Log `path_hex` | Exact bytes in lowercase hex (omitted if `path` is already exact) |
| Index `provenance` | `path` (display text) and `raw` (exact bytes, part of primary key) |
| `--json` / Web API | `path`, plus `path_hex` only when `path` is not exact ([details](commands.md#paths-that-are-not-utf-8)) |

- [`ingest --root-path DIR --device NAME`](commands.md#ingest) records paths
  with `DIR` replaced by `/`, so a mounted backup can keep its original paths.
- Skipping unchanged files, `verify`, and `export` all operate on exact bytes.
- Legacy records from older builds store only a lossy `path` (`U+FFFD`);
  re-ingesting those files hashes them again and logs their exact path bytes.

## Read-only mounts

[`castle mount`](commands.md#mount) reads paths from the index under a
shared lock. It closes SQLite and releases the lock before assigning names
and inode numbers. Filesystem requests continue using the previous tree
until the new one is ready. On Linux an open directory keeps its listing
until closed. NFS has no directory open operation. On macOS a directory
removed before its first read can return a stale handle error.

- A background thread checks the index and device logs for changes. On change
  it tries the shared lock, skipping a busy store, and opens the index afresh
  (including after `reindex`).
- Checks are normally a second apart. After a refresh attempt Castle waits
  at least ten times as long as the attempt took. If reading the index or log
  fails, it waits at least 30 seconds before retrying the same files. A change
  to those files bypasses the 30-second delay.
- Both layouts select the current content of each device and source path
  by greatest `last_seq`, breaking ties by `last_at` then hash. Linux preserves
  raw names, including non-UTF-8 bytes. On macOS each invalid byte appears
  as `\xNN` in hexadecimal. Both systems distinguish case and composed and
  decomposed accents. Names are shortened to fit 255 bytes.
- With `--layout folders`, device folders use the same names as folder exports.
  Each directory is a separate level. Paths containing `.` or `..` components
  are skipped and counted. A directory wins a name clash with a file. The
  file gets `~` and a hash prefix before its extension, lengthened as needed.
- With `--layout tags`, each matching tag folder gets its own inode for the
  file under its [export name](commands.md#export-open). Every file in a
  name clash gets a hash suffix. For names without extensions, Castle reads
  the blob after releasing the lock. It keeps successful type checks in
  memory by hash across refreshes while the content remains selected.
- File sizes and modification times come from the index. A directory gets the
  newest modification time below it. Directory entries are sorted by name.
- Each file inode identifies one visible path and hash, so the kernel can
  cache its immutable bytes. Unchanged paths keep their inode numbers. New
  content gets a new number. Refresh invalidates changed directory entries and
  attributes. Linux evicts cached pages for retired inodes. The macOS NFS
  client rechecks attributes after a second.
- Each open that reaches Castle checks the blob's size against the index. A size
  mismatch or an unexpected end of file gives an I/O error. Use
  [`verify --full`](#verify) to check hashes. After removal an existing handle
  can keep reading until closed. On macOS another reader can share that
  handle until the [mount refreshes](commands.md#mount).
- Castle writes no previews or copies through the mount. Programs reading
  it may save copies elsewhere, beyond the reach of `castle remove`.

## Ingesting a file, step by step

1. Copy the file into `tmp/`, mark it read-only (`0400`), fsync it, re-hash it,
   and link it into `blobs/`. Every newly created parent directory is fsynced as
   well.
2. Check file size and mtime before and after copying; if the source changed
   mid-copy, fail rather than logging mismatched metadata.
3. Read files sequentially rather than memory-mapping them, so truncated files
   or failing disks return I/O errors instead of crashing with `SIGBUS`.
4. Append and fsync the log record, then update `index.sqlite`. Log syncs and
   index commits batch every 5,000 files.

On macOS, durability requires `F_FULLFSYNC`, which flushes the entire drive
cache. Threads syncing concurrently share a single flush (`src/fsync.rs`) on
local APFS and HFS+ volumes so ingest workers do not serialize on redundant
flushes. Network and FUSE filesystems sync each file individually.

Crash safety:

- At worst, a crash leaves an unlogged blob in `blobs/`, which `castle verify`
  reports.
- `index.sqlite` records the last log sequence number it applied (`log_state`);
  if an index update failed or was interrupted, the next command rebuilds it
  first.
- A torn log line at the end of a file is moved aside the next time Castle
  writes to that log (or completed if only its trailing newline is missing).

## Adding files from the web UI

How [*Add files*](web-ui.md#adding-files) writes uploads (`src/web_ingest.rs`):

- Each request carries a JSON line naming its files (device, paths, sizes,
  times), then their bytes.
- [Scan](web-ui.md#saving-a-scan) uses the same uploads. It sends the PDF
  before optional originals and skips the size and modification time
  shortcut. Under the publishing lock Castle compares the staged hash to
  the current content at the exact device and path. A different hash
  fails that file. An exact retry can still apply tags. A new PDF with
  originals also needs an unused folder matching its basename.
- Without the store lock, each file is written to `tmp/`, made read-only,
  fsynced and hashed, all through the file kept open (never its path).
  Files whose content the store lacks are also analysed there. A file that
  cannot be analysed is not stored.
- Then, under the exclusive lock, each copy is checked to still be the file
  written (same inode), linked into `blobs/`, and logged and indexed as
  `castle ingest` does. The log is synced once per request, before the
  index commits.
- A command that cleans `tmp/` meanwhile (`ingest`, `replicate`) deletes the
  copies. Held open, they keep their inode, so no other file can pass for
  them. They are reported as interrupted and sent again. Nothing unlogged
  reaches `blobs/`.
- A request carrying more bytes than its files is refused as a whole.
- A crash leaves at worst copies in `tmp/`, which the next `castle ingest`
  deletes.
- Tags given in the dialog are ordinary `tag` records in the device's log,
  each after its file's `ingest` record, in the same sync and index
  transaction, as `castle ingest --tag` writes them. Files not sent, as
  unchanged, are tagged by a request of their own, under the exclusive lock.
- Records are ordinary `ingest` and `tag` records: nothing in the store
  format changes.

## OCR on demand

How `castle ocr` and web UI OCR jobs update the store (see
[OCR](metadata.md#ocr)):

- OCR runs without holding the store lock: blobs never change, and pages pipe
  directly to Tesseract without temporary files.
- Saving a result acquires the exclusive lock, writes `ocr/ab/cd/<hash>` via
  `tmp/` (write, fsync, rename, fsync parent), and updates the index text so it
  matches what `reindex` produces.
- If the file was removed or OCRed concurrently, the result is discarded.
- A crash between writing `ocr/` and updating the index leaves saved text
  unindexed until the next `castle reindex`.
- Only files without saved OCR text are OCRed: replication copies kept OCR text
  only where absent, so changed text would not reach replicas.

## Log replay

- Every record receives a monotonically increasing sequence number under the
  exclusive store lock across all device logs. Rebuilds replay in sequence
  order.
- Legacy records without sequence numbers replay first, ordered by timestamp.
- Any other unreadable line is damage, not an interrupted write. Every command
  reading the log stops with its file, line number, and recovery steps (see
  [A damaged log](backups.md#a-damaged-log)), keeping the previous index. A
  damaged last line also stops read-only commands (`find`, `serve`), which check
  the index against the log's end.

## reindex

- Leaves `tmp/` as it is: it also runs on its own when the index is behind
  the log, then also in `castle serve`, whose uploads are in `tmp/`.
- First scrubs the log of removed content's history, as `remove` does (older
  versions kept it). Content re-ingested afterward stays.
- Builds a new index beside the old one and swaps it in atomically. An index
  from a version before this scrubbing is rebuilt automatically, so deleted rows
  do not linger in its free pages.
- Runs automatically when the index is missing or from another schema version.
- Fails if a logged blob is missing or unreadable, keeping the previous index if
  it was still current.

## verify

Checks the store directly against the log:

- Damaged log lines, with file and line number (if any exist, further checks
  stop because they require a readable log)
- Logged blobs missing from disk
- Blobs on disk with no log entry
- Removed blobs still present on disk
- Removed content whose history (paths, tags) still appears in the log
  (`reindex` scrubs it)
- Mismatches between `index.sqlite` and the log (blobs, sources, tombstones,
  tags, corrections)
- Stray files inside `blobs/` outside expected hash paths

`verify --full` also re-hashes every blob, reporting read errors separately from
hash mismatches.

## remove

- Logs a tombstone before deleting anything, so `reindex` never brings the
  content back.
- Deletes the blob and its saved OCR text.
- Blocks future ingests of the same content unless `--allow-removed` is passed.
- Also accepts hashes of unlogged blobs on disk (to clean up `verify` findings
  after an interrupted ingest or removal) without writing a tombstone, so the
  original can still be ingested later.
- Rewrites log files atomically before deleting the blob so removed content
  keeps only its tombstone: its ingests (source paths), tags, corrections, and
  earlier removals are dropped, along with incomplete lines mentioning it (torn
  last lines and `*.torn-*` files). Traces of an unlogged blob (such as a torn
  ingest record) are removed too. An interruption leaves the blob on disk so
  `verify` reports it and re-running `remove` finishes cleanup.
- Overwrites deleted index rows via SQLite `secure_delete` (including FTS5) and
  deletes any abandoned `index.sqlite.new`.
- Cannot erase data retained by the filesystem, SSD wear-leveling, or backups.
  See [Removing content from backups](backups.md#removing-content-from-backups).

## Replication

How `castle replicate TO` copies what `TO` lacks (see
[`replicate`](commands.md#replicate)):

- Records are matched by content equality ignoring `seq`; each store assigns its
  own sequence numbers.
- Missing records are appended to the matching device log, numbered after all of
  `TO`'s existing records, in source replay order.
- Records from before the source's last removal of their content (history kept
  by an older version) are never copied.
- Records of content `TO` removed are skipped unless they follow a removal `TO`
  will have (its own last one if the source shares it, or one copied now), so
  only content re-ingested with `--allow-removed` returns.
- Removals are always copied. Content removed in both stores (even at different
  times) ends up with the same tombstone in both. Copying a removal into `TO`
  deletes its blob and scrubs its history, as `remove` does.
- Missing blobs referenced by `TO`'s log are copied back if the source has them.
- Write order mirrors ingest: copy, fsync, re-hash, and link blobs (with their
  OCR text), then append and fsync log records, then update the index
  incrementally so it matches `reindex`.
- OCR text for blobs `TO` already holds goes into the index first, then into
  `ocr/`, so text added by `castle ocr`, the web UI, or `reindex --ocr` reaches
  replicas that lack it.
- Crash recovery is idempotent: a crash leaves at worst blobs without records,
  OCR text not yet copied, or removed blobs still on disk; running again
  finishes all of them.
- Verifies the source has every blob its log references before writing anything
  to `TO`.
- Concurrent conflicting edits to the same blob in both stores (e.g. tagging in
  one and untagging in the other) each land last in the other store and can
  diverge; re-apply the desired change in one store and replicate.
- Local two-store locks are acquired in canonical path order, preventing
  deadlocks during simultaneous bidirectional replication.

### Over SSH

`castle replicate HOST:PATH` runs `ssh -T HOST castle replicate-receive PATH`
(`src/remote.rs`):

- Exchanges newline-delimited JSON messages on stdin/stdout, streaming raw blob
  bytes after size headers in batches (no per-blob round trips).
- Forwards remote stderr locally, rendering `\x01castle-progress` lines as local
  progress bars.
- Handshakes protocol version, Castle version, and source store format upfront;
  incompatible protocols or newer formats fail before anything is written.
- Streams each blob into remote `tmp/` and re-hashes it before linking; log
  records are written only after every blob has arrived intact.
- The destination checks every received record and device log filename before
  writing anything; the source checks every hash it is asked for.
- Passes `-T` to `ssh` to disable PTY allocation (which would corrupt binary
  framing), overriding `~/.ssh/config`.
- Holds a shared lock on the source for the whole run and uses a non-blocking
  exclusive lock attempt on the destination, preventing deadlocks if two
  machines replicate to each other at once.

## Index tables

| Table | Contents |
|-------|----------|
| `blobs` | One row per live blob: hash, size, sniffed MIME type, kind |
| `provenance` | Every `(device, path)` source: size, mtime, ingest timestamp |
| `removed` | Tombstones for removed hashes |
| `media` | Capture time, GPS and camera from EXIF (photos) and `ffprobe` (videos), audio release days, document dates from `pdfinfo` (PDFs) and ebook, comic and Office metadata, and dates from filenames |
| `phash` | 64-bit perceptual hashes of photos for `dups --similar` |
| `docmeta` | What documents say about themselves: title, authors, publisher, publication date, ISBN, creation date, … ([EPUB, MOBI](metadata.md#books-epub-mobi), [FB2](metadata.md#fictionbook-fb2), [comics](metadata.md#comics-cbz-cbr), [Office](metadata.md#office-documents)) |
| `audiometa` | [Audio tags and duration](metadata.md#audio), including title, artists, album, track and release date |
| `tags` | Active tags per blob, replayed from the log |
| `corrections` | Manual capture time and location overrides from the log |
| `text_fts` | SQLite FTS5 index over text, PDFs, DjVu, EPUBs, MOBIs, FictionBooks, comics' summaries, Office documents, and OCRed photos (first 1 MiB per blob), plus books', comics' and Office documents' titles and authors, and audio titles, artists and albums |
| `log_state` | Highest applied log sequence number (behind log triggers rebuild) |
