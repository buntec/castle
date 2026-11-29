# castle

[![CI](https://github.com/buntec/castle/actions/workflows/ci.yml/badge.svg)](https://github.com/buntec/castle/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A self-hosted, content-addressed archive for immutable personal files (photos,
videos, PDFs, scans, exported documents). Files are stored under their BLAKE3
hash and found through their metadata, not through a folder hierarchy.

**Status: early prototype.** The store format may still change.

## Usage

Building needs Rust and [Bun](https://bun.sh), which builds the web UI that is
embedded in the binary.

```sh
cargo install --path .

castle ingest --dry-run ~/Sync/Photos         # what would be stored, how much is duplicate
castle ingest ~/Sync/Photos ~/Sync/Archive    # copy into the store; originals are untouched
castle stats                                  # sources, stored blobs, duplication, metadata coverage

castle find 'lease AND 2019'                  # full-text (SQLite FTS5 syntax)
castle find --mime image/ --after 2019-06 --before 2019-07
castle find --near 38.72,-9.14 --radius 10    # photos and videos taken within 10 km of Lisbon
castle find --near 'Paris, Texas'             # or near a city or town, 5 km by default
castle find --path taxes                      # paths the content was ingested from
castle find --kind document 'Mietvertrag'     # kinds: image video audio document text archive other
castle find --kind document invoice --paths   # stored files, for piping
castle find --mime application/pdf --no-text  # PDFs without text: usually scans
castle show 6d941b40                          # everything known about one blob

castle tag 'Lisbon 2019' 6d941b40 0a1f2e      # tags: any short label, not case-sensitive
castle find --near Lisbon --after 2019-06 --before 2019-07 --hashes | castle tag 'Lisbon 2019' -
castle untag 'Lisbon 2019' 0a1f2e
castle tags                                   # every tag and how many files have it
castle find --tag 'lisbon 2019' --kind image  # repeat --tag for files with all of them
castle correct 6d941b40 --taken '2019-06-14 12:30' --location Lisbon
castle correct 6d941b40 --reset taken         # back to what the file itself says

castle open 6d941b40                          # open with the default app
castle export 6d941b40 0a1f2e -o ~/Desktop    # copy out under the original names
castle find --after 2019-06 --before 2019-07 --export ~/june-2019   # all matches

castle serve                                  # web UI on localhost: search, view, download

castle remove 6d941b40                        # delete for good (asks first)
castle verify [--full]                        # log, store and index agree? --full re-hashes everything
castle reindex                                # rebuild the index from the store
```

Exported files get the name they were last ingested with (plus an extension
detected from the content if the name had none) and the original modification
time. Existing files are never overwritten: a different file with the same name
gets a numbered name (shortened if needed to fit the 255-byte name limit), an
identical one is reused. Exported files get the permissions new files in the
destination normally get (your umask applies). `find` shows 50 results unless
you pass `--limit`; `find --export`, `--paths` and `--hashes` give all matches unless you pass one.
`castle open` exports into a new private temporary folder, which the OS cleans
up with the rest of its temp files, and runs `open` (macOS) or `xdg-open`,
failing if it reports an error; set `CASTLE_OPENER` to use something else. The
store is not locked while the opener runs.

Re-running `castle ingest` on the same folders skips a file only if the same
path was ingested before with the same size and the same modification time to
the nanosecond, and that content is still in the store; anything else is hashed
again. `castle ingest` exits with an error if any file could not be ingested
(files that were stored stay stored), so a script can safely gate the deletion
of originals on its exit status. Once ingested, originals can be deleted: the
store has the content, and the index remembers where it came from.

Tags and corrections are log records like ingests, so they survive
`castle reindex` and reach every copy of the store. A tag is at most 100
characters, without commas; tags that differ only in case, by Unicode's rules
(`Straße` and `STRASSE`), are the same tag, written the way it was first
written. `castle correct` sets the capture time
(`2019-06-14 12:30`, `2019-06-14`, `2019-06` or `2019`; local time, with `Z` or
an offset such as `+02:00` if known) or the location (a place name, as for
`--near`, or `LAT,LON`) of any file, photos or not; searches, sorting and
`show` then use it, and `show` also says what the file itself says. A time
known only to the year or month stands for that whole period: `--after` and
`--before` find it if it overlaps the range searched. A removed
file loses its tags and corrections. The first tag or correction upgrades the
store to format 2, which castle versions without tags refuse to open (rather
than misread).

`castle serve` serves a web UI on 127.0.0.1 (port 8071, or a free port if that
is taken; `--port` to choose) and opens it in the browser (`--no-open` to only
print the link). It searches with the same filters as `find`, as a list or a
grid of photo previews, shows photos, videos, audio and PDFs, and downloads
files under their original names. Its only changes to the store are tags and
corrections, made in a file's details; it never changes or deletes files. Previews (JPEG,
PNG, GIF, WebP, TIFF and BMP up to 256 MiB; not HEIC or RAW) are made when they
are asked for and never written to disk, and the browser is told not to store
previews or files either, so no copy outlives a `castle remove`. Tags and
corrections made in the UI are logged under the device name of the machine
running `castle serve`. The printed
link carries a random token that signs a browser in until the server stops; the
server answers only requests for `localhost`, `127.0.0.1` or `[::1]`, and only
signed-in browsers get the API; a change must also come from the UI's own
page. A stored file is shown in the browser only if
it is an image (not SVG), video, audio or PDF, and in a sandbox; everything
else is a download. While another castle command changes the store the UI says
so instead of waiting; photo previews, which need only the stored file, keep
coming.

Commands that change the store (`ingest`, `remove`, `reindex`) take an
exclusive lock on it; the others take a shared lock, open the index read-only
and write nothing (`ingest --dry-run` included), so they also work on a
read-only copy of a store. A second castle process waits until the store is
free. The exception is an index left by an older castle: any command rebuilds
it first if it can write to the store. On a read-only copy (or if the rebuild
fails), an index that only lacks newer metadata (such as that of videos) is used
as it is, with a note; one whose tables have changed cannot be read there.

`--near` takes a city or town by name as well as coordinates. Names come from
an offline list of about 34,000 places (GeoNames places with 15,000 or more
people, plus capitals and city districts) built into the binary, so a search
never leaves your machine. A name ignores case, accents and hyphens, and can be
in another language or script (`München`, `Lisboa`, `東京`). It means the most populous place
whose main name it is, or, if there is none, the most populous place with the
name as an alternate name. Narrow it with a region or country after commas:
`Paris, Texas`, `Paris, TX`, `Paris, US`. A qualifier that is the country of
one such place and the region of another is an error (`Richmond, CA`: Canada or
California?); write it out or give both (`Richmond, CA, US`). `find` prints
which place it chose, and the web UI shows it with the results. A country or region on its own is
not a place to search near.

Each device writes its own log, named after `--device` (default: the
hostname). Device names must not be empty.

The store is `~/.local/share/castle/store`; use `--store` or `CASTLE_STORE`
for another location. Copies are copy-on-write clones on APFS, Btrfs and XFS
when source and store are on the same volume.

## Store layout

```text
castle-store.json      marker with the store format; castle refuses other directories
lock                   held by every castle command (exclusive while changing the store)
blobs/ab/cd/<blake3>   immutable, read-only files named by their content hash
log/<device>.jsonl     append-only records: ingest (source path, size, mtime), remove,
                       tag, untag, correct
index.sqlite           derived from blobs + log; `castle reindex` rebuilds it
```

The store is private to its owner: directories are 0700, files 0600 and blobs
0400. The index and log contain file names and the text of your files.

Each file is copied to `tmp/`, synced, hashed again, made read-only and linked
into `blobs/`; every new directory on the way is synced into its parent. Its
size and modification time are checked before and after: a file that changes
while it is being ingested is reported as an error rather than recorded with
values that do not match the stored bytes. Files are hashed by reading them,
not by memory-mapping, so a file truncated meanwhile or a failing disk gives an
error instead of a crash. Only
then is its log record written and synced, and only after that is the index
updated. A crash can at worst leave a blob without a log record, which
`castle verify` reports. The index records the last log record it has applied:
if a write was logged but its index update failed or was interrupted, the next
command rebuilds the index before using it. A log line cut short by a crash is moved aside the next
time castle writes to that log (or completed, if only its newline is missing).

Every log record has a sequence number, assigned under the store lock and
increasing across all devices' logs; rebuilding the index replays records in
that order. Records from castle versions before sequence numbers are replayed
first, by timestamp. Any other unreadable log line stops a rebuild with its file
and line number, and the previous index stays in place.

`castle reindex` builds a complete new index next to the old one and swaps it in
when done; castle does the same automatically when the index is missing or from
another version. It exits with an error if any logged blob is missing or
unreadable; if blobs could not be read and the previous index is still current,
the previous index is kept. `castle verify` checks the store against the log, not just against
the index: logged blobs missing from disk, blobs on disk that were never logged,
removed blobs still on disk, an index whose blobs, sources or tombstones
disagree with the log, and files in `blobs/` outside their expected location.
`--full` also re-hashes every blob and reports read errors separately from
corruption.

`castle remove` logs a tombstone before deleting, so a rebuild does not bring the
content back, and ingesting the same content again is refused unless you pass
`--allow-removed`. It also accepts hashes of blobs that are only on disk, to
clean up what `castle verify` reports after an interrupted ingest or removal; a
blob that was never logged is deleted without a tombstone, so its original can
still be ingested later.

### Index

| table        | contents                                                        |
|--------------|-----------------------------------------------------------------|
| `blobs`      | one row per stored content: hash, size, sniffed MIME type, kind |
| `provenance` | every (device, path) a blob was ingested from: size, mtime, when |
| `removed`    | tombstones of removed content                                   |
| `media`      | capture time, GPS, camera of photos (EXIF) and videos (ffprobe) |
| `tags`       | tags of each blob, from the log                                 |
| `corrections`| capture times and locations set by hand, from the log           |
| `text_fts`   | FTS5 over text, PDFs and DjVu (first 1 MiB of text per blob)    |

Text from PDFs and DjVu comes from `pdftotext` (poppler) and `djvutxt`
(djvulibre) when they are on `PATH`. Without them those files are stored and
indexed without text; install the tool and run `castle reindex`.

Capture time, location and camera of videos come from their container tags,
(MP4, QuickTime, 3GP and the other formats ffmpeg reads),
read by `ffprobe` (ffmpeg) when it is on `PATH`; without it videos are indexed
without them (install it and run `castle reindex`). Apple's local creation date
is preferred; otherwise the time is the container's `creation_time`, which is
UTC (shown with a `Z`), though some cameras write local time there. Photos
and videos with no capture time in their metadata are dated from a source
filename such as `IMG_20150614_123045.jpg` or `VID_20150614_123045.mp4`.

Scanned PDFs have no text layer. `ingest` and `reindex` say how many they
found, and `find --no-text` lists them. `castle reindex --ocr` OCRs them with
`pdftoppm` (poppler) and `tesseract` (first 100 pages each); `ingest --ocr`
does the same for new content as it arrives. Pick languages with
`--ocr-lang deu+eng` (default `eng`). OCR takes seconds per page, so its
result is kept in the store under `ocr/`, and later rebuilds, with or without
`--ocr`, reuse it; to OCR a file again, delete its file there and run
`castle reindex --ocr`. If OCR fails on a page, what it read is searchable
but not kept, and the next `--ocr` run tries again. DjVu scans are not OCRed yet.

Skipped by default: `.stfolder`, `.stversions`, `.stignore`, `.DS_Store` and
Syncthing temp files. Add more with `--exclude NAME`.

## Backups

The store is plain files that never change plus append-only logs, which any
file backup tool handles well. With [restic](https://restic.net), which also
encrypts and deduplicates:

```sh
STORE=~/.local/share/castle/store

# Back up. `castle locked` holds off ingests and removals while the command
# runs (searches keep working), so the snapshot is consistent. The index and
# tmp/ are derived or transient, so they are left out. ocr/ is derived too,
# but slow to redo, so it is kept.
castle locked -- restic backup \
    --exclude "$STORE/tmp" --exclude "$STORE/index.sqlite*" \
    --exclude "$STORE/index.rebuilding" "$STORE"

# Restore, rebuild the index, check everything against the log.
restic restore latest --target /tmp/restored
castle --store "/tmp/restored$STORE" reindex
castle --store "/tmp/restored$STORE" verify --full
```

Always back up through `castle locked` (or while no castle command is
running). A backup taken during an ingest can capture log records whose blobs
it read before they existed: a restore of such a snapshot is missing those files.

Restore into an empty directory from time to time and run `verify --full`: a
backup is only as good as the last restore that worked.

**Removing content from backups too.** `castle remove` deletes a blob from the
store, but existing snapshots still contain it. To purge it everywhere:

```sh
castle remove 6d941b40                  # note the full hash it prints
restic rewrite --forget --exclude "$STORE/blobs/6d/94/<full hash>" \
    --exclude "$STORE/ocr/6d/94/<full hash>"   # its OCR text, if it is a scan
restic prune
```

Snapshots older than the removal then report that blob as missing when
restored (their log does not record the removal yet); snapshots taken after it
are consistent. Note that the log, in the store and in every snapshot, still
records the path the removed content was ingested from.

## Development

Common tasks are in the [`justfile`](justfile). Run `just` to list them.
`just ci` runs the same checks as CI. `just try <dirs>` ingests into a
repo-local `.dev/store`, so experiments never touch your real store.

The web UI lives in [`frontend/`](frontend) (React, TypeScript, Vite and the
[Astryx](https://github.com/meta/astryx) design system; its conventions are in
`frontend/AGENTS.md`). `build.rs` builds it into `frontend/dist` with Bun.
`just dev` runs it with hot reload against the dev store, and
`just check-frontend` type-checks it and runs `astryx doctor`.
`CASTLE_WEB_TOKEN` fixes the sign-in token, for development only.

`data/places.tsv` and `data/countries.tsv` are generated from GeoNames by
`just places` (`scripts/places.py`, which downloads the current data).

## Known gaps / next steps

- [x] Tags and corrections as log records
- [ ] Replication: copy missing blobs and log records to a second store
- [ ] `castle remove` keeps the removed content's source paths in the log
- [ ] EXIF inside camera RAW files: untested (HEIC verified)
- [ ] Non-UTF-8 paths are currently stored lossily
- [ ] Web UI: previews of HEIC and RAW photos and of videos

## License

MIT. See [LICENSE](LICENSE).

The place names in `data/` are from [GeoNames](https://www.geonames.org/),
licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/),
trimmed and filtered by `scripts/places.py`.
