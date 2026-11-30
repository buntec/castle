# Backups

The store is immutable files plus logs that only grow (except on `remove`), which any file backup tool
handles well. Example with [restic](https://restic.net), which also encrypts
and deduplicates:

```sh
STORE=~/.local/share/castle/store

# Back up. The index and tmp/ are derived or transient, so leave them out.
# ocr/ is derived too, but slow to redo, so keep it.
castle --store "$STORE" locked -- restic backup \
    --exclude "$STORE/tmp" --exclude "$STORE/index.sqlite*" \
    --exclude "$STORE/index.rebuilding" "$STORE"

# Restore, rebuild the index, check everything against the log.
restic restore latest --target /tmp/restored
castle --store "/tmp/restored$STORE" reindex
castle --store "/tmp/restored$STORE" verify --full
```

- **Always back up through `castle locked`** (or while no castle command runs).
  It holds off ingests and removals; searches keep working. A backup taken
  during an ingest can capture log records for blobs it read before they
  existed, so a restore would miss those files.
- **Test restores.** Restore into an empty directory now and then and run
  `verify --full`. A backup is only as good as the last restore that worked.

## A second store

`castle replicate /Volumes/Backup/castle` keeps a second, complete store up
to date (a drive, or another machine: `castle replicate nas:castle`, over
SSH), ready to use as it is. Unlike a snapshot
backup, it has no history: a removal is replicated too. See
[commands](commands.md#replicate).

## A damaged log

A log line that is complete but not a record (a disk error, an edit by hand)
stops every castle command with its file and line. `castle verify` lists all
of them. To repair:

1. Keep a copy of the damaged log file.
2. Then either:
   - **From a backup of this store:** restore that one log file and run
     `castle verify`. Blobs ingested since the backup show as "not in the
     log": ingest their originals again. Tags and corrections made since then
     are lost.
   - **From a replica:** delete the damaged line, then copy back what this
     store now lacks: `castle --store /Volumes/Backup/castle replicate
     ~/.local/share/castle/store`. Do not copy the replica's log files over:
     each store numbers its records itself.
3. Run `castle verify` again.

A line you can read and repair by hand (see [store format](store-format.md))
is the third option.

## Removing content from backups

`castle remove` deletes a blob from the store, but old snapshots still have it.
To purge it everywhere:

```sh
castle show 6d941b40                    # note the full hash: remove prints only 12 digits
castle remove 6d941b40
restic rewrite --forget --exclude "$STORE/blobs/6d/94/<full hash>" \
    --exclude "$STORE/ocr/6d/94/<full hash>"   # its OCR text, if it is a scan
restic prune
```

- Snapshots older than the removal then report that blob as missing on restore
  (their log does not record the removal yet). Later snapshots are consistent.
- The store's log forgets the path the removed content was ingested from,
  but snapshots from before the removal still have it, until you `restic forget`
  them (rewriting them without their log would make them unrestorable).
