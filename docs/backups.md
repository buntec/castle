# Backups

A Castle store consists of immutable blobs and append-only logs (rewritten only
on `remove`), which works well with snapshot backup tools. `castle backup` and
`castle restore` drive [restic](https://restic.net), which adds encryption and
deduplication, and know what to leave out, what to lock, and how to check a
restored store.

## Setting up restic

- Install restic (`brew install restic`, `apt install restic`, `nix profile
  add nixpkgs#restic`, or a [release binary](https://github.com/restic/restic/releases)).
  `castle restore` needs restic 0.17 or later: some distributions ship older
  ones (check `restic version`).
- Create a repository once with `restic init`; Castle does not.
- Tell restic where the repository is and how to get its password, in
  restic's own environment (`RESTIC_REPOSITORY`, `RESTIC_PASSWORD_FILE`,
  `RESTIC_PASSWORD_COMMAND`, ...), or in the [config file](config.md):

```toml
[backup]
repository = "sftp:nas:/srv/restic"      # restic's --repo
password_command = "pass show restic"    # restic's --password-command

[tools]
restic = "/opt/restic/bin/restic"        # if restic is not on PATH
```

restic keeps a local cache of repository files (`~/.cache/restic`, or
`RESTIC_CACHE_DIR`). They are encrypted, as in the repository, so it holds
nothing readable of the store; it saves restic downloading them again.

## castle backup

```sh
castle backup                                  # one snapshot of the store
castle backup -- --one-file-system --verbose   # anything after -- goes to restic
```

- Runs `restic backup` on the store's absolute path, under the same lock as
  `castle locked`: ingests and removals wait until it is done; searches go on,
  and the web UI stays up (its changes report busy). Castle holds the lock
  until restic has stopped, also when interrupted: it waits up to 30 seconds
  for restic to remove its repository lock; a second Ctrl-C kills restic at
  once. The lock keeps a
  backup from capturing log records for blobs copied after it read `blobs/`.
- Leaves out what is derived or transient: `tmp/`, `index.sqlite*`,
  `index.rebuilding`, `.castle-write-test-*`. Keeps `ocr/`, since OCR is slow
  to redo.
- Tags the snapshot `castle`, which is how `castle restore` finds it.
- Exits with restic's status.
- Castle neither schedules backups nor expires old snapshots: run
  `castle backup` from cron, launchd or a systemd timer, and
  `restic forget --tag castle --keep-daily 7 --keep-weekly 5 --prune` as you
  see fit.

## castle restore

To a new machine: install Castle and restic, make the repository reachable
(and the `[backup]` settings, if you used them), then:

```sh
castle restore                                 # into the store Castle would use
castle restore /mnt/data/castle                # or into DIR
castle restore --snapshot 4f2a9c1e /mnt/data/castle
```

- Restores into `DIR`, or else into the store set by `--store`,
  `CASTLE_STORE` or the config file (default `~/.local/share/castle/store`).
- Refuses a target that exists and is not an empty directory: it never
  restores over, or merges into, an existing store.
- Takes the newest snapshot tagged `castle`, or the one `--snapshot` names.
  If the repository holds snapshots of several stores (two machines), it says
  so. Run `restic snapshots --tag castle` with `RESTIC_HOST` unset to list all
  hosts, as Castle does.
- The store lands directly in the target, wherever it was on the old machine
  (the snapshot's path, e.g. `/home/sam/.local/share/castle/store`). A
  snapshot of more than one path is refused, as Castle cannot tell which is
  the store.
- Makes the restored store owner-only (directories `0700`, files `0600`,
  blobs `0400`), then runs `castle reindex` and `castle verify --full` on it.
  Castle refuses symbolic links and special files in the restored tree.
- Restores into a private temporary directory beside the target (so the
  parent directory must be writable), checks it there, then moves it into
  place if the target is still missing or empty.
- If restic fails, on Ctrl-C, or if the snapshot holds symbolic links or
  special files, the temporary copy is deleted and nothing is moved.
- If reindex or verify find problems, the store is moved into place all the
  same, as it may be repaired (see [A damaged log](#a-damaged-log)), and
  Castle exits non-zero.
- New ingests on the new machine go to a log named after its hostname.

## Testing restores

```sh
castle restore --check                         # the newest snapshot
castle restore --check --snapshot 4f2a9c1e
TMPDIR=/mnt/scratch castle restore --check     # somewhere with more space
```

- Restores into a new owner-only directory in `$TMPDIR` (else `/tmp`; on
  macOS, `$TMPDIR` is a per-user folder), runs `reindex` and `verify --full`
  there, and deletes it: also on failure, and on Ctrl-C (at once, even
  during a long `verify --full`). The
  live store is not touched.
- Needs as much free space there as the store takes. On Linux, `/tmp` is
  often in memory (tmpfs). Set `TMPDIR` outside the configured store,
  on a filesystem with enough space.
- Run it periodically: a backup is only as good as its restore.

## Other backup tools

`castle locked -- <command>` runs any command under the same lock as
`castle backup`, and exits with its status. Leave out the same files, e.g.
with rsync:

```sh
castle locked -- rsync -a --delete --exclude /tmp --exclude '/index.sqlite*' \
    --exclude /index.rebuilding --exclude '/.castle-write-test-*' \
    ~/.local/share/castle/store/ /mnt/backup/castle/
```

To restore, copy the store into an empty directory, then run
`castle --store DIR reindex` and `castle --store DIR verify --full`.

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
have it. Castle does not purge them; to purge it from restic snapshots too
(`STORE` is the store's absolute path, as in the snapshots):

```sh
STORE=~/.local/share/castle/store
castle show 6d941b40                    # note the full 64-char hash
castle remove 6d941b40
restic rewrite --forget --exclude "$STORE/blobs/6d/94/<full hash>" \
    --exclude "$STORE/ocr/6d/94/<full hash>"
restic prune
```

- Snapshots taken before the removal report that blob as missing on restore,
  because their log predates the tombstone (`castle restore` restores them,
  but exits non-zero). Later snapshots are consistent.
- The live log forgets the removed file's source paths, but pre-removal
  snapshots still keep those log lines until you expire them with
  `restic forget` (rewriting them without their log would make them
  unrestorable).
