# Backups

A Castle store consists of immutable blobs and append-only logs (rewritten only
on `remove`), which works well with snapshot backup tools. Example with
[restic](https://restic.net), which adds encryption and deduplication:

```sh
STORE=~/.local/share/castle/store

# Back up the store. Skip derived/transient index and tmp files,
# but keep ocr/ since OCR is slow to redo.
castle --store "$STORE" locked -- restic backup \
    --exclude "$STORE/tmp" --exclude "$STORE/index.sqlite*" \
    --exclude "$STORE/index.rebuilding" "$STORE"

# Restore, rebuild the index, and verify every blob against the log.
restic restore latest --target /tmp/restored
castle --store "/tmp/restored$STORE" reindex
castle --store "/tmp/restored$STORE" verify --full
```

- **Always back up through `castle locked`** (or when no Castle command is
  running). `castle locked` blocks ingests and removals while allowing searches.
  Without it, a backup taken mid-ingest can capture log records for blobs copied
  after the backup already scanned `blobs/`.
- **Test restores periodically** into an empty directory and run
  `castle verify --full`.

## A second store

`castle replicate /Volumes/Backup/castle` keeps a second, complete store up to
date on a drive or over SSH (`castle replicate nas:castle`). Unlike a snapshot
backup, a replica has no history: removals are replicated too. See
[`replicate`](commands.md#replicate).

## A damaged log

A complete log line that fails to parse (due to disk corruption or manual
editing) stops Castle commands with the file and line number. Run
`castle verify` to list all damaged lines. To recover:

1. Keep a copy of the damaged log file first.
2. Repair it using one of three options:
   - **From a backup:** restore that log file and run `castle verify`. Blobs
     ingested since the backup appear as unlogged; re-ingest their originals.
     Tags and corrections made since the backup are lost.
   - **From a replica:** delete the damaged line, then replicate missing data
     back from the replica (`castle --store /Volumes/Backup/castle replicate
     ~/.local/share/castle/store`). Do not copy log files directly from a
     replica, because each store assigns its own sequence numbers.
   - **Manually:** fix the line following [Store format 1](store-format.md).
3. Run `castle verify` again.

## Removing content from backups

`castle remove` deletes a blob from the store, but older backup snapshots still
have it. To purge it from restic snapshots too:

```sh
castle show 6d941b40                    # note the full 64-char hash
castle remove 6d941b40
restic rewrite --forget --exclude "$STORE/blobs/6d/94/<full hash>" \
    --exclude "$STORE/ocr/6d/94/<full hash>"
restic prune
```

- Snapshots taken before the removal report that blob as missing on restore,
  because their log predates the tombstone. Later snapshots are consistent.
- The live log forgets the removed file's source paths, but pre-removal
  snapshots still keep those log lines until you expire them with
  `restic forget` (rewriting them without their log would make them
  unrestorable).
