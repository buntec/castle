# Performance

Benchmarks for stores with hundreds of thousands of files, and how to measure
again. All numbers use a synthetic corpus; no personal files are involved.

## Measuring

```sh
just scale                          # 100,000 files in a temp directory
just scale 500000                   # larger corpus
just scale 20000 /tmp/castle-20k    # kept in a directory of your own
```

- `examples/synth_corpus.rs` deterministically generates a mixed corpus for a
  given `N` and seed: small JPEGs with EXIF dates (2000-2024) and GPS near a
  dozen cities, resized/re-encoded near-duplicates, exact copies, text notes,
  and PDFs.
- `scripts/scale.sh` ingests the corpus into a fresh store and times CLI
  commands, re-ingest, `reindex`, `verify`, and web API calls (search, timeline,
  map, folders, bulk tagging), printing wall time, CPU (user + system as a share
  of one core), and peak RSS (at least 5-8 MiB from the Perl timeout wrapper).
- Never uses a real store or your config file. Temporary directories are deleted
  on exit unless `KEEP=1`; a named directory is kept and must be empty or have a
  `.castle-scale` marker from an earlier run.
- Disk use is ~10 KB per file (~5 GB for 500k files). Refuses to start beyond
  `MAX_GB` (default 20) or half of free disk space.
- `STEP_TIMEOUT` (default 3600 s) bounds every step so a hang fails cleanly.
- Set `CASTLE_BIN=path` to test another build, or `REUSE_STORE=1` on a kept
  directory to skip ingest.

## Results

Measured on an Apple silicon Mac (arm64, APFS), shared with other work; treat
small differences as noise. "Before" is `v0.1.0` (`main` at `cda4249`), measured
with an earlier generator whose photos differed only in pixel patterns (file
count, kinds, and sizes were identical: 391 MB at 100k).

### 100k files

| Step | Before (s) | After (s) | After CPU | Before MiB | After MiB |
|------|-----------:|----------:|----------:|-----------:|----------:|
| ingest | 688.60 | 177.80 | 155% | 71 | 158 |
| ingest again (all unchanged) | 3.13 | 1.87 | 290% | 31 | 112 |
| tag 10k files (CLI, stdin) | 0.13 | 0.13 | 84% | 14 | 23 |
| reindex | 8.44 | 7.65 | 1349% | 161 | 238 |
| verify | 1.96 | 1.62 | 98% | 277 | 210 |
| verify --full | 3.11 | 2.93 | 676% | 277 | 229 |
| find invoice (full text) | 0.05 | 0.02 | 50% | 9 | 8 |
| find zephyrine (rare word) | 0.00 | 0.01 | 0% | 8 | 8 |
| find --after 2010 --before 2011 | 0.04 | 0.02 | 50% | 9 | 8 |
| find --near Paris | 0.12 | 0.13 | 92% | 72 | 72 |
| find --near Paris, all | 0.13 | 0.13 | 92% | 73 | 73 |
| find --tag trip | 0.06 | 0.04 | 100% | 9 | 8 |
| find --tag trip, all | 0.16 | 0.14 | 92% | 17 | 17 |
| find --path 0042 | 0.16 | 0.16 | 93% | 8 | 8 |
| find --sort name | 0.44 | 0.21 | 95% | 10 | 8 |
| find (no filter) | | 0.10 | 100% | | 8 |
| show (with similar photos) | | 0.00 | | | 5 |
| stats | 0.13 | 0.16 | 93% | 9 | 10 |
| dups | 0.10 | 0.11 | 90% | 7 | 8 |
| dups --similar | 0.44 | 0.23 | 95% | 41 | 37 |
| GET /api/find (first page) | 0.22 | 0.11 | | | |
| GET /api/find text=invoice | 0.02 | 0.01 | | | |
| GET /api/find located (map, 10k) | 0.28 | 0.26 | | | |
| GET /api/find tags=trip | 0.05 | 0.04 | | | |
| GET /api/blobs/HASH (details) | | 0.01 | | | |
| GET /api/stats | 0.14 | 0.14 | | | |
| GET /api/tags | 0.00 | 0.00 | | | |
| POST /api/batch tag 10k | 0.16 | 0.14 | | | |
| POST /api/batch untag 10k | 0.16 | 0.14 | | | |
| serve (whole session) | | | | 32 | 42 |

- `v0.1.0` did not record CPU percentage; its ingest used ~40% of one core.
- `dups --similar` changed mainly because the older generator's pixel patterns
  fell into one huge cluster of "similar" photos.
- `reindex` ran in 7.7-10.4 s across runs (normal shared-machine variance).
- Store size: 583 MB (161 MB index) for the 391 MB corpus.

### The Folders view, 100k files

Measured later on the same kind of machine, with 100k paths on one device. A
folder listing scans its prefix range on `provenance`'s primary key (no
secondary index), so the device root is slowest while a leaf folder scans only
its own entries:

| Request | Wall (s) |
|---------|---------:|
| GET /api/folders (devices) | 0.12 |
| GET /api/folders (device root) | 0.12 |
| GET /api/folders (corpus folder, all paths) | 0.12 |
| GET /api/folders (one leaf folder) | 0.01 |
| GET /api/folders text=invoice | 0.13 |
| GET /api/find (first page), same run | 0.08 |
| GET /api/stats, same run | 0.11 |

Selections (ticked rows) were measured later still, with a listing of the same
device's top for comparison. Counting reads the same paths as a listing and
keeps 32 bytes per different file; the files themselves, and which are also
elsewhere (a lookup per file), are only fetched when an action is clicked, for
at most 10,000 files:

| Request | Wall (s) |
|---------|---------:|
| GET /api/folders (device root), same run | 0.15 |
| POST /api/folders/selection (whole device, counted) | 0.18 |
| POST /api/folders/selection (one leaf folder, its files) | 0.02 |

### 500k files

"Before" times `v0.1.0` queries on a 500k store built by the new build (`v0.1.0`
hung during ingest; see below). "After" numbers were measured before a fix that
also gave newly created indexes the 64 MiB page cache (instead of SQLite's 2 MiB
default), which sped up 100k ingest by 10% and `reindex` by 25%.

| Step | Before (s) | After (s) | After CPU | Before MiB | After MiB |
|------|-----------:|----------:|----------:|-----------:|----------:|
| ingest | — (hangs) | 1866 | 68% | | 288 |
| ingest again (all unchanged) | 92.2 | 19.3 | 262% | 132 | 208 |
| reindex | 44.0 | 63.3 | 758% | 641 | 707 |
| verify | 10.7 | 10.4 | 57% | 1467 | 855 |
| find (no filter) | 0.79 | 0.58 | 98% | | 8 |
| find --sort name | 1.08 | 1.14 | 99% | | 8 |

Additional 500k steps (after):

| Step | Wall (s) | CPU | Peak MiB |
|------|---------:|----:|---------:|
| verify --full | 19.5 | 294% | 890 |
| find invoice (full text) | 0.86 | 19% | 8 |
| find zephyrine (rare word) | 0.01 | | 8 |
| find --after 2010 --before 2011 | 0.52 | 23% | 10 |
| find --near Paris (page / all) | 0.18 / 0.25 | 72% | 74 |
| find --tag trip (page / all) | 0.22 / 0.45 | 72% | 18 |
| find --path 0042 | 1.19 | 73% | 8 |
| stats | 1.03 | 93% | 10 |
| dups | 0.98 | 77% | 8 |
| dups --similar | 2.84 | 92% | 150 |
| GET /api/find (first page) | 0.77 | | |
| GET /api/find text=invoice | 0.09 | | |
| GET /api/find located (map, 10k) | 1.76 | | |
| GET /api/find tags=trip | 0.18 | | |
| GET /api/stats | 1.22 | | |
| POST /api/batch tag / untag 10k | 0.19 / 0.15 | | |
| serve (whole session) | | | 65 |

- Store size: 2.8 GB (734 MB index) for the 2.0 GB corpus.
- `reindex` was slower than `v0.1.0` at 500k (57-71 s vs. 44 s); tracked as a
  follow-up.

### The old build hangs

`v0.1.0` could hang permanently during an ingest of many photos. It hung at 100k
and at 20k files of this corpus (at 4,500 files), with 0% CPU. Profiling with
`sample` showed a rayon thread-pool deadlock:

- Every ingest worker (on rayon's global pool) blocked sending to a full writer
  channel.
- The writer decoded a JPEG for perceptual hashing via `jpeg-decoder`, which
  dispatched parallel work onto the same global rayon pool and waited for it.
- Because every global pool thread was already blocked on the writer, no thread
  was left to decode.

This triggered when duplicate races forced the writer to decode a blob already
stored but not yet indexed. Giving workers their own thread pool fixed it. The
test `writer_decoding_photos_does_not_hang` (`src/ingest.rs`) forces the writer
to decode every file with a two-slot channel: on the old code it hung in each of
two runs (failing after its 120 s timeout); with the fix it takes about a
second.

## What changed

| Bottleneck | Fix |
|------------|-----|
| Serialized per-file `F_FULLFSYNC` flushes on macOS (~40% of one core) | Coalesce concurrent flushes into one `F_FULLFSYNC` ([`src/fsync.rs`](../src/fsync.rs)); write order in [Store](store.md) unchanged |
| SQLite rollback journal rewritten every 500 files | Batch commits and log syncs every 5,000 files; 64 MiB page cache |
| Sequential stat and per-file lookups on re-ingest | Parallel stat and blob checks in chunks of 4,096 files |
| `verify` allocating owned strings for every source | Stream SQLite rows against borrowed replayed log entries |
| Queries without `--near` sorting all matches before paginating | Push `LIMIT` into SQL for bounded top-N sorting |
| Global rayon pool deadlock during ingest | Dedicated thread pool for ingest workers |

## Tried and dropped

Replacing rowid tables with `WITHOUT ROWID` hash-keyed tables plus
`provenance(hash, path)` and `blobs(kind, hash)` indexes sped up `stats` and
`find --sort name` at 500k files, but caused random inserts across an 800 MB
index far larger than SQLite's page cache (2 MiB in those runs). That regressed
500k ingest to 2671 s at 50% CPU, compared to 1866 s at 68% CPU with the
existing schema (version 15).

## What is still slow

- Ingest is bound by filesystem metadata syscalls (`clone`, `link`, `chmod`,
  `mkdir`, `unlink`, which APFS serializes per directory) and the single SQLite
  writer thread (just over one core total CPU).
- `verify` keeps the full replayed log in memory (855 MiB peak at 500k files,
  ~1.7 KB/file).
- `reindex` and `verify --full` saturate all cores on hashing and image
  decoding.

## Follow-ups

- Hash-keyed or covering indexes for `stats` and `find --sort name`, built after
  ingest rather than updated randomly mid-ingest.
- Sorting ingest batches by hash before committing to touch fewer index pages.
- Larger SQLite page cache or WAL mode during ingest only.
- Preparing index rows in worker threads to reduce single-writer load.
- Lower-memory `verify` without keeping the full replayed log in RAM.
- Investigating the 500k `reindex` regression relative to `v0.1.0`.
