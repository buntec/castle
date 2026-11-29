# Store

## Layout

```text
castle-store.json      marker with the store format; castle refuses other directories
lock                   held by every castle command (exclusive while changing the store)
blobs/ab/cd/<blake3>   immutable, read-only files named by their content hash
log/<device>.jsonl     appended records: ingest (source path, size, mtime), remove,
                       tag, untag, correct
ocr/ab/cd/<blake3>     kept OCR text of scans (derived, but slow to redo)
index.sqlite           derived from blobs + log; `castle reindex` rebuilds it
tmp/                   files being ingested
```

- The blobs and the log are the source of truth. Everything else is derived.
- Private to its owner: directories 0700, files 0600, blobs 0400.
- The index and log contain file names and the text of your files.
- Each device writes its own log, named after the hostname (or `ingest --device`).

## Source paths

On Unix a path is bytes and need not be valid UTF-8. Each one is kept exactly:

| where                  | form                                                 |
|------------------------|------------------------------------------------------|
| log `path`             | text: valid UTF-8 as is, each other byte as `\xNN`   |
| log `path_hex`         | the exact bytes in hex; only if `path` is not exact  |
| index `provenance`     | `path` (text) and `raw` (exact bytes, the key)       |

- Skipping unchanged files, `verify` and `export` go by the exact bytes.
- An older castle ignores `path_hex` and reads `path`, which still tells
  different paths apart.
- Records from older versions have only a lossy `path` (`�` for each invalid
  byte). Ingesting such a file again hashes it once more and logs its exact path.

## Ingesting a file, step by step

1. Copy to `tmp/`, make read-only, sync, hash again, link into `blobs/`.
   Every new directory on the way is synced into its parent.
2. Size and mtime are checked before and after. A file that changed meanwhile
   is an error, not a record that mismatches the stored bytes.
3. Files are read, not memory-mapped: a truncated file or failing disk gives an
   error, not a crash.
4. Only then is the log record written and synced, then the index updated.

Crash safety:

- At worst a crash leaves a blob without a log record; `castle verify` reports it.
- The index records the last log record it applied. If an index update failed
  or was interrupted, the next command rebuilds the index first.
- A log line cut short by a crash is moved aside the next time castle writes to
  that log (or completed, if only its newline is missing).

## Log replay

- Every record has a sequence number, assigned under the store lock and
  increasing across all devices' logs. Rebuilds replay in that order.
- Records from before sequence numbers are replayed first, by timestamp.
- Any other unreadable line stops a rebuild with its file and line number; the
  previous index stays.

## reindex

- First has the log forget removed content's history, as `remove` does: an
  older castle kept it. Content ingested again afterwards stays.
- Builds a new index next to the old one and swaps it in when done. An index
  from a castle before this forgetting is rebuilt automatically, so no deleted
  rows linger in its free space.
- Happens automatically when the index is missing or from another version.
- Exits with an error if a logged blob is missing or unreadable. If blobs could
  not be read and the previous index is still current, it is kept.

## verify

Checks the store against the log, not just the index:

- logged blobs missing from disk
- blobs on disk that were never logged
- removed blobs still on disk
- removed content whose history (paths, tags) is still in the log (`reindex`
  forgets it)
- an index whose blobs, sources, tombstones, tags or corrections disagree with the log
- files in `blobs/` outside their expected location

`--full` also re-hashes every blob, reporting read errors separately from corruption.

## remove

- Logs a tombstone before deleting, so a rebuild does not bring the content back.
- Deletes the blob and its kept OCR text.
- Ingesting the same content again is refused unless you pass `--allow-removed`.
- Also accepts hashes of blobs that are only on disk, to clean up what `verify`
  reports after an interrupted ingest or removal.
- A blob that was never logged is deleted without a tombstone, so its original
  can still be ingested later.
- Then rewrites the logs so that removed content keeps only its tombstone: its
  ingests (source paths), tags, corrections and earlier removals are dropped.
  Replay gives the same index without them. Incomplete records mentioning it
  (torn last lines, `*.torn-*` files) go too.
- Each rewritten log is replaced atomically, before the blob is deleted. An
  interruption leaves the blob, so `verify` reports it and `remove` finishes.
- Traces of a blob that was never logged (a torn record of its ingest) go too.
- The index overwrites deleted rows (`secure_delete`, also in its full-text
  index), so no paths or words of removed content stay in `index.sqlite`. A
  rebuild abandoned before its swap (`index.sqlite.new`) is deleted.
- Cannot reach what the filesystem, an SSD or a backup still has of old files.
- To purge it from backups too, see [backups](backups.md#removing-content-from-backups).

## Index tables

| table         | contents                                                         |
|---------------|------------------------------------------------------------------|
| `blobs`       | one row per stored content: hash, size, sniffed MIME type, kind  |
| `provenance`  | every (device, path) a blob was ingested from: size, mtime, when |
| `removed`     | tombstones of removed content                                    |
| `media`       | capture time, GPS, camera of photos (EXIF) and videos (ffprobe)  |
| `tags`        | tags of each blob, from the log                                  |
| `corrections` | capture times and locations set by hand, from the log            |
| `text_fts`    | FTS5 over text, PDFs and DjVu (first 1 MiB of text per blob)     |
| `log_state`   | highest log sequence number applied (index behind log = rebuild) |
