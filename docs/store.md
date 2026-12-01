# Store

How castle uses its store. The exact on-disk format, which castle commits
to, is [store format 1](store-format.md).

## Layout

```text
castle-store.json      marker: {"castle_store_format": 1}; castle refuses other directories
lock                   held by every castle command (exclusive while changing the store)
blobs/ab/cd/<blake3>   immutable, read-only files named by their content hash
log/<device>.jsonl     appended records: ingest (source path, size, mtime), remove,
                       tag, untag, correct
ocr/ab/cd/<blake3>     kept OCR text of scans and photos (derived, but slow to redo)
index.sqlite           derived from blobs + log; `castle reindex` rebuilds it
tmp/                   files being ingested
```

- The blobs and the log are the source of truth. Everything else is derived.
- Private to its owner: directories 0700, files 0600, blobs 0400.
- The index and log contain file names and the text of your files.
- Each device writes its own log, named after the hostname (or `ingest --device`).
- A store of a newer format is refused, not misread: "Upgrade castle".
- Stores from before format 1 (`{"castle_store": 1}` or `2`) are read as they
  are and get the format 1 marker before castle first writes to their log.
  Castles from before format 1 then refuse them.

## Source paths

On Unix a path is bytes and need not be valid UTF-8. Each one is kept exactly:

| where                  | form                                                 |
|------------------------|------------------------------------------------------|
| log `path`             | text: valid UTF-8 as is, each other byte as `\xNN`   |
| log `path_hex`         | the exact bytes in hex; only if `path` is not exact  |
| index `provenance`     | `path` (text) and `raw` (exact bytes, the key)       |
| `--json`, the web API  | `path` and, only if it is not exact, `path_hex` ([details](commands.md#paths-that-are-not-utf-8)) |

- Skipping unchanged files, `verify` and `export` go by the exact bytes.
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
   Records are synced, and the index committed, every 5000 files.

Every sync makes the file durable before castle goes on. On macOS that takes
`F_FULLFSYNC`, which flushes the drive's whole cache; threads syncing at the
same moment share one flush (`src/fsync.rs`), so ingest workers do not wait
for one each. Only on local APFS and HFS+: on network and FUSE file systems
a flush may cover only its own file, so each file gets one. The order of
writes is the same.

Crash safety:

- At worst a crash leaves a blob without a log record; `castle verify` reports it.
- The index records the last log record it applied. If an index update failed
  or was interrupted, the next command rebuilds the index first.
- A log line cut short by a crash is moved aside the next time castle writes to
  that log (or completed, if only its newline is missing).

## OCR on demand

`castle ocr` and the web UI's OCR jobs (see [metadata](metadata.md#ocr)):

- OCR runs without the store lock: blobs never change, and OCR writes no
  files (pages go to tesseract through a pipe).
- The result is kept under the exclusive lock: the text into `ocr/` (written
  to `tmp/`, synced, renamed, the directory synced), then the index's text
  of that file. The index ends up as `reindex` builds it.
- A file removed meanwhile, or OCRed by another command, is left alone: the
  result is discarded.
- A crash between the two leaves the text kept but not yet searchable;
  `castle reindex` indexes it.
- Only files without kept OCR text are OCRed: replication copies kept text
  only where there is none, so changed text would not reach replicas.

## Log replay

- Every record has a sequence number, assigned under the store lock and
  increasing across all devices' logs. Rebuilds replay in that order.
- Records from before sequence numbers are replayed first, by timestamp.
- Any other unreadable line is damage, not an interrupted write. Every
  command that reads the log there stops with its file and line number and
  what to do (see [backups](backups.md#a-damaged-log)); the previous index
  stays. A damaged last line also stops commands that only read an index
  that is up to date (`find`, `serve`): they check it against the log's end.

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

- damaged log lines, each with file and line (then nothing else is checked:
  that needs a readable log)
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

## Replication

`castle replicate TO` (see [commands](commands.md#replicate)):

- A record is missing from `TO` if no record there says the same (sequence
  numbers aside). Each store numbers records itself.
- Copies go into the log file of the same name (the device), numbered after
  all of `TO`'s records, in the source's replay order.
- Records from before the source's last removal of their content (history an
  older castle kept) are never copied.
- Records of content `TO` removed are left out, unless they follow a removal
  `TO` will have: its own last one, if the source has it too, or one copied
  now. So only content ingested again after a removal comes back.
- Removals are always copied. Content removed in both stores, at different
  times, ends up with the same tombstone in both.
- A removal that is copied deletes the blob in `TO`, and its log forgets the
  content's history, as `remove` does.
- Blobs `TO`'s log names but its disk lacks are copied back if the source has
  them.
- Order, as for ingest: blobs (copied, synced, hashed, linked) with their OCR
  text, then log records (synced), then the index. The index is updated from the
  copied records, not rebuilt; it ends up as `reindex` would build it.
- OCR text for blobs `TO` already had goes into the index first, then into
  `ocr/`: OCR text kept since the last run, by `castle ocr`, the web UI or
  `reindex --ocr`, reaches replicas that lack it.
- A crash leaves at worst blobs without records, OCR text not yet copied, or
  removed blobs still on disk; running it again finishes all of these.
- Checks the source before writing anything: fails if it lacks a blob its log
  names (`castle verify` there).
- Changes made to the same file in both stores between runs (a tag added in
  one and taken away in the other, two corrections) each end up last in the
  other store, so the two can disagree. Make the change again in one store
  and replicate.
- Locks are taken in the order of the stores' paths, so replicating both ways
  at once cannot deadlock.

### Over SSH

`castle replicate HOST:PATH` runs `ssh HOST castle replicate-receive PATH`.
The castle there replicates into its store as above, from this one, which
this castle serves over the connection (`src/remote.rs`):

- Requests and answers are JSON lines on the remote castle's stdin and
  stdout; blobs follow a header with their size as raw bytes. Requests take
  many hashes at once, and blobs come back to back, so there is no round
  trip per blob.
- Its stderr comes back: messages are printed, its progress bars (sent as
  lines starting with `\x01castle-progress`) drawn here.
- Both ends say hello first: protocol and castle versions, and the source's
  store format. Different protocols, or a format newer than the destination's
  castle reads, are an error before anything is written.
- Each blob is streamed into `tmp/` there and hashed before it is linked, so a
  blob cut short or damaged is refused. Records are only written once every
  blob has arrived.
- Records received are checked as records read from a log are, and their log
  file names too, before anything is written. The source checks every hash
  it is asked for.
- `ssh -T`: never a terminal, which would mangle the bytes, even if
  `~/.ssh/config` asks for one.
- The source is locked (shared) here for the whole run. The destination's
  lock is only tried: two machines replicating to each other at once would
  otherwise wait for each other forever.

## Index tables

| table         | contents                                                         |
|---------------|------------------------------------------------------------------|
| `blobs`       | one row per stored content: hash, size, sniffed MIME type, kind  |
| `provenance`  | every (device, path) a blob was ingested from: size, mtime, when |
| `removed`     | tombstones of removed content                                    |
| `media`       | capture time, GPS, camera of photos (EXIF) and videos (ffprobe)  |
| `phash`       | 64-bit perceptual hashes of photos, for `dups --similar`         |
| `tags`        | tags of each blob, from the log                                  |
| `corrections` | capture times and locations set by hand, from the log            |
| `text_fts`    | FTS5 over text, PDFs, DjVu and OCRed photos (first 1 MiB per blob) |
| `log_state`   | highest log sequence number applied (index behind log = rebuild) |
