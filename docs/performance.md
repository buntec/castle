# Performance

How castle holds up with hundreds of thousands of files, and how to measure
it again. All numbers are from a made-up corpus; no real files were used.

## Measuring

```sh
just scale            # 100000 files in a new temporary directory
just scale 500000     # larger
just scale 20000 /tmp/castle-20k   # in a directory of your own, kept
```

- `examples/synth_corpus.rs` makes the corpus, the same for the same N and
  seed: small JPEGs with EXIF dates (2000–2024) and GPS near a dozen cities,
  near-duplicates (resized, re-encoded), exact copies, text notes, PDFs.
- `scripts/scale.sh` ingests it into a new store in the same directory and
  times each command, re-ingest, `reindex`, `verify`, and the web API's
  search, timeline, map, folders and bulk tagging calls. It prints a table: wall
  time, CPU (user + system time, as a share of one core) and peak memory.
  Peak memory is at least the timeout wrapper's (Perl, 5–8 MiB).
- It never uses a real store, nor your config file: castle runs with its
  defaults. A temporary directory is deleted at the end unless `KEEP=1`; a
  directory you name is kept, and must be empty or one from an earlier run
  (it has a `.castle-scale` marker).
- Disk use is about 10 KB per file (500k files: 5 GB); the run refuses to
  start beyond `MAX_GB` (default 20) or half the free space.
- `STEP_TIMEOUT` (seconds, default 3600) bounds every step, so a hang is
  reported as a failed step instead of waited on.
- `CASTLE_BIN=path` measures another build; `REUSE_STORE=1` on a kept
  directory skips the ingests.

## Results

An Apple silicon Mac (arm64), APFS, shared with other work: treat small
differences as noise. "Before" is v0.1.0 (main at `cda4249`).

Before was measured with an earlier version of the generator, whose photos
differed only in their pixel patterns; the file count, kinds and sizes were
the same (corpus 391 MB at 100k).

### 100k files

| step | before s | after s | after CPU | before MiB | after MiB |
|------|---------:|--------:|----------:|-----------:|----------:|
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
| find (no filter) |  | 0.10 | 100% |  | 8 |
| show (with similar photos) |  | 0.00 |  |  | 5 |
| stats | 0.13 | 0.16 | 93% | 9 | 10 |
| dups | 0.10 | 0.11 | 90% | 7 | 8 |
| dups --similar | 0.44 | 0.23 | 95% | 41 | 37 |
| GET /api/find (first page) | 0.22 | 0.11 |  |  |  |
| GET /api/find text=invoice | 0.02 | 0.01 |  |  |  |
| GET /api/find located (map, 10k) | 0.28 | 0.26 |  |  |  |
| GET /api/find tags=trip | 0.05 | 0.04 |  |  |  |
| GET /api/blobs/HASH (details) |  | 0.01 |  |  |  |
| GET /api/stats | 0.14 | 0.14 |  |  |  |
| GET /api/tags | 0.00 | 0.00 |  |  |  |
| POST /api/batch tag 10k | 0.16 | 0.14 |  |  |  |
| POST /api/batch untag 10k | 0.16 | 0.14 |  |  |  |
| serve (whole session) |  |  |  | 32 | 42 |

- CPU is user + system time over wall time: 100% is one core busy. The old
  build's runs did not record it; its ingest used about 40% of one core.
- `dups --similar` differs mostly because of the corpus: the old generator's
  photos fell into one huge group of "similar" ones.
- `reindex` measured 7.7–10.4 s across runs of the new build: within the
  noise of a shared machine.
- Store 583 MB (index 161 MB) for a 391 MB corpus.

### The Folders view, 100k files

Measured later, on the same kind of machine, with the corpus's 100k paths on
one device. A folder's listing reads every path under it (a range of the
primary key of `provenance`, no index of its own), so the top of a device is
the slowest; a folder of files reads only its own.

| request | wall s |
|---------|-------:|
| GET /api/folders (devices) | 0.12 |
| GET /api/folders (a device's top) | 0.12 |
| GET /api/folders (corpus folder, all paths) | 0.12 |
| GET /api/folders (one folder of files) | 0.01 |
| GET /api/folders text=invoice | 0.13 |
| GET /api/find (first page), same run | 0.08 |
| GET /api/stats, same run | 0.11 |

### 500k files

"Before" here is the old build's queries on a 500k store built by the new
build: it never finished a 500k ingest (see below). These "after" numbers
were measured before a fix that gives new indexes the 64 MiB page cache
too (they had SQLite's default, 2 MiB): at 100k files that fix made ingest
10% faster and `reindex` 25% faster.

| step | before s | after s | after CPU | before MiB | after MiB |
|------|---------:|--------:|----------:|-----------:|----------:|
| ingest | — (hangs) | 1866 | 68% | | 288 |
| ingest again (all unchanged) | 92.2 | 19.3 | 262% | 132 | 208 |
| reindex | 44.0 | 63.3 | 758% | 641 | 707 |
| verify | 10.7 | 10.4 | 57% | 1467 | 855 |
| find (no filter) | 0.79 | 0.58 | 98% | | 8 |
| find --sort name | 1.08 | 1.14 | 99% | | 8 |

After, the rest:

| step | wall s | CPU | peak MiB |
|------|-------:|----:|---------:|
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

- Store 2.8 GB (index 734 MB) for a 2.0 GB corpus.
- `reindex` was faster with the old build in the one run measured (44 s
  against 57–71 s for the new build across runs). Not looked into; it is a
  follow-up.

### The old build hangs

v0.1.0 can hang for good during an ingest of many photos. It hung at 100k
and at 20k files of this corpus (at 4,500 files), with 0% CPU. `sample` of
the stuck process showed:

- every worker thread blocked sending its result to the writer (the channel
  was full);
- the writer decoding a JPEG (for a perceptual hash) with `jpeg-decoder`,
  which ran its parallel decode on rayon's global pool and waited for it;
- that pool's threads were the workers, all blocked: no thread was left for
  the decode.

The writer decodes a photo itself when a file's content is already stored
but not indexed, which happens at random as workers race over duplicates.
The fix gives the workers their own pool. The test
`writer_decoding_photos_does_not_hang` (`src/ingest.rs`) makes the writer
decode every file with a two-slot channel. On the old code it hung in each
of two runs, failing after its 120 s timeout; with the fix it takes a second.

## What changed

| bottleneck | fix |
|------------|-----|
| On macOS every file needed several `F_FULLFSYNC`s (each flushes the whole drive cache), one at a time: ingest used about 40% of one core | Threads syncing at the same time share one flush ([`src/fsync.rs`](../src/fsync.rs)); the write order in [store.md](store.md) is unchanged |
| The writer rewrote SQLite's rollback journal every 500 files | Commit (and sync log records) every 5000 files; 64 MiB page cache |
| Re-ingest looked up each file's last record one by one, with stats in sequence | Stats and blob checks in parallel, in chunks of 4096 files |
| `verify` built sets of owned strings for every source | Compares log and index by streaming the index against borrowed log entries |
| Searches without `--near` sorted every match before taking a page | `LIMIT` in SQL: a bounded top-N sort |
| Ingest hang (above) | A worker pool of its own |

## Tried and dropped

Tables keyed by hash without rowids, with indexes `provenance(hash, path)`
and `blobs(kind, hash)`, made `stats` and `find --sort name` on 500k files
several times faster. But they put every insert at a random place in an
index of 800 MB, far beyond SQLite's page cache (2 MiB in those runs): the 500k ingest took
2671 s at 50% CPU, against 1866 s at 68% with the index as it was. The
index keeps its schema (version 15).

## What is still slow

- Ingest is now bound by file system metadata calls (clone, link, chmod,
  mkdir, unlink: APFS serializes them per directory) and by the single
  writer thread (SQLite inserts). CPU use is a little over one core.
- `verify` keeps the replayed log in memory: 855 MiB peak at 500k files,
  about 1.7 KB per file.
- `reindex` and `verify --full` use all cores and are bound by hashing and
  decoding.

## Follow-ups

- An index layout for big stores: hash-keyed tables or covering indexes for
  the joins `stats` and sorting by name need, without random inserts during
  ingest (say, built at the end of an ingest, or kept in a separate table).
- Sorted inserts: sort each batch by hash before writing it, so a commit
  touches fewer index pages.
- A larger page cache, or WAL mode, during ingest only.
- Less work on the single writer thread: prepare index rows
  in the workers.
- `verify` without the whole replayed log in memory.
- Why `reindex` of 500k files measured slower than with v0.1.0 (above).
