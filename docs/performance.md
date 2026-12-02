# Performance

Benchmarks for stores with hundreds of thousands of files, and how to reproduce
them. All measurements use a synthetic corpus—no personal files are involved.

## Measuring

```sh
just scale                          # 100,000 files in a temp directory
just scale 500000                   # larger corpus
just scale 20000 /tmp/castle-20k    # kept in a custom directory
```

- `examples/synth_corpus.rs` deterministically generates a mixed corpus for a given `N` and seed: small JPEGs with EXIF dates (2000–2024) and GPS near a dozen cities, resized/re-encoded near-duplicates, exact duplicates, text notes, and PDFs.
- `scripts/scale.sh` ingests the corpus into a fresh store and times CLI commands, re-ingest, `reindex`, `verify`, and web API calls (search, timeline, map, folders, bulk tagging), printing wall time, CPU usage (user + system as a percentage of one core), and peak RSS (floor of 5–8 MiB from the Perl timeout wrapper).
- Never touches a real store or your config file. Temporary directories are deleted on exit unless `KEEP=1`; named directories are kept and must be empty or contain a `.castle-scale` marker from a prior run.
- Corpus disk usage is ~10 KB per file (~5 GB for 500k files). Refuses to run if estimated usage exceeds `MAX_GB` (default 20) or half of free disk space.
- `STEP_TIMEOUT` (default 3600 s) caps every step so hangs fail cleanly.
- Set `CASTLE_BIN=path` to benchmark another binary, or `REUSE_STORE=1` on a kept directory to skip ingest.

## Results

Measured on an Apple silicon Mac (arm64, APFS) under light background load;
treat small differences as noise. "Before" is `v0.1.0` (`main` at `cda4249`),
measured with an earlier generator producing identical counts, types, and sizes
(391 MB at 100k files) with different pixel patterns.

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
- `dups --similar` changed primarily because the older generator's pixel patterns collapsed into one large similarity cluster.
- `reindex` ranged from 7.7–10.4 s across runs (normal shared-machine variance).
- Store size: 583 MB (161 MB index) for the 391 MB corpus.

### The Folders view, 100k files

Measured later on the same machine across 100k paths on one device. Listing a
folder scans its prefix range on `provenance`'s primary key (no secondary
index), so the device root is slowest while leaf folders scan only their own
entries:

| Request | Wall (s) |
|---------|---------:|
| GET /api/folders (devices) | 0.12 |
| GET /api/folders (device root) | 0.12 |
| GET /api/folders (corpus folder, all paths) | 0.12 |
| GET /api/folders (one leaf folder) | 0.01 |
| GET /api/folders text=invoice | 0.13 |
| GET /api/find (first page), same run | 0.08 |
| GET /api/stats, same run | 0.11 |

### 500k files

"Before" times `v0.1.0` queries against a 500k store built by the newer binary
(`v0.1.0` hung during ingest; see below). "After" numbers predate a fix applying
the 64 MiB SQLite page cache to newly created indexes too (which later sped up
100k ingest by 10% and `reindex` by 25%).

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
- `reindex` was slower than `v0.1.0` at 500k (57–71 s vs. 44 s); tracked as a follow-up.

### The old build hangs

`v0.1.0` could deadlock permanently when ingesting many photos (observed at 4,500
files on 20k and 100k runs, 0% CPU). Profiling with `sample` revealed a rayon
thread-pool deadlock:

- All ingest workers (on rayon's global pool) blocked sending to a full writer channel.
- The writer thread decoded a JPEG for perceptual hashing via `jpeg-decoder`, which dispatched parallel work onto the same global rayon pool and waited for it.
- Because every global pool thread was already blocked on the writer, decoding never made progress.

This triggered whenever duplicate races forced the writer to decode a blob
already stored but not yet indexed. Giving ingest workers a dedicated thread
pool fixed it (covered by `writer_decoding_photos_does_not_hang` in
`src/ingest.rs`).

## What changed

| Bottleneck | Fix |
|------------|-----|
| Serialized per-file `F_FULLFSYNC` flushes on macOS (~40% of one core) | Coalesce concurrent flushes into one `F_FULLFSYNC` ([`src/fsync.rs`](../src/fsync.rs)); write order in [Store](store.md) unchanged |
| SQLite rollback journal rewritten every 500 files | Batch commits and log syncs every 5,000 files; 64 MiB page cache |
| Sequential stat and per-file lookups on re-ingest | Parallel stat and blob checks in chunks of 4,096 files |
| `verify` allocating owned strings for every provenance row | Stream SQLite rows against borrowed replayed log entries |
| Queries without `--near` sorting all matches before paginating | Push `LIMIT` into SQL for bounded top-N sorting |
| Global rayon pool deadlock during ingest | Dedicated thread pool for ingest workers |

## Tried and dropped

Replacing rowid tables with `WITHOUT ROWID` hash-keyed tables plus
`provenance(hash, path)` and `blobs(kind, hash)` indexes sped up `stats` and
`find --sort name` at 500k files, but caused random B-tree inserts across an
800 MB index exceeding SQLite's page cache—regressing 500k ingest from 1866 s
to 2671 s. Kept the existing schema (version 15).

## What is still slow

- Ingest is bottlenecked by filesystem metadata syscalls (`clone`, `link`, `chmod`, `mkdir`, `unlink`, which APFS serializes per directory) and the single SQLite writer thread (~1+ core total CPU).
- `verify` holds the full replayed log in memory (~855 MiB at 500k files, ~1.7 KB/file).
- `reindex` and `verify --full` saturate all cores on hashing and image decoding.

## Follow-ups

- Secondary/covering indexes for `stats` and `find --sort name` built after ingest rather than updated randomly mid-ingest.
- Sorting ingest batches by hash before committing to improve B-tree locality.
- Larger SQLite page cache or WAL mode during ingest.
- Preparing SQLite rows on worker threads to reduce single-writer load.
- Lower-memory `verify` without holding the full replayed log in RAM.
- Investigating the 500k `reindex` regression relative to `v0.1.0`.
