---
name: castle
description: Search and manage the user's castle archive, a content-addressed store of their personal files (photos, videos, PDFs, scans, documents). Use when the user asks to find, show, count, tag, date, locate, OCR, export or open files in castle, their archive or their photo store, e.g. "find the photos from the 2019 trip and export them" or "tag everything under that folder as taxes-2023".
---

# castle

castle keeps the user's files under their BLAKE3 hash and finds them by
metadata (capture time, place, type, text, tags), not by folder. Docs:
https://buntec.github.io/castle/ ; `castle <command> --help` lists every flag
of the installed version.

## Before you start

- `castle --version` checks that it is installed. If it is not, point the user
  to https://buntec.github.io/castle/install/ and stop.
- `castle config` shows which store is in use. Use that store; do not pass
  `--store` unless the user asks.
- To try something out, use a throwaway store with made-up files: make a
  directory once with `mktemp -d`, then pass the same `--store TMP/store` to
  every command (`castle --store TMP/store ingest DIR`). Never experiment on
  the user's store.

## Safety

| commands | rule |
|---|---|
| `find` (without `--export`), `show`, `stats`, `dups`, `tags`, `config`, `info`, `skill show`, `ingest --dry-run`, `replicate --dry-run` | read only: run freely |
| `tag`, `untag`, `correct`, `ocr`, `ingest`, `export`, `find --export`, `open`, `replicate` | change the store or write files: first say what you will run and on how many files, then run it |
| `skill install`, `skill remove` | only when the user asks |
| `remove` | only after the user confirms, naming the files (names and hashes) |

- `remove` deletes content for good and scrubs it from the log. It cannot be
  undone, and `replicate` carries the removal to other stores. You have no
  terminal, so it needs `--yes`: pass it only after that confirmation.
- Do not run `reindex`, `mount`, `serve`, `service`, `locked`, `backup`, `restore` or
  `config init` unless asked. Never touch files inside the store directory: export copies instead.
- Never send file contents, names or paths to outside services (web search,
  APIs, issue trackers). `--near` resolves places offline.
- Every store command, `find` too, waits while another changes the store (an
  ingest, a removal); one that changes the store also waits for a backup
  (`castle backup`, `castle locked`). That is not a hang: say what it is waiting for.
  `castle serve` may run meanwhile; it does not block commands.

## Questions and commands

Add `--json` and parse stdout. `find --json` gives every match unless you
pass `--limit`. `dups` (and `dups --similar`) gives only the 20 largest
groups, with no sign of more: pass `--limit` with a large number for all.

| question | command |
|---|---|
| files matching text, type, date, place, tag | `castle find [TEXT] --kind image --after 2019-06 --before 2019-07 --near Lisbon --tag T --json` |
| files from a folder | `castle find --path /full/folder/ --json` |
| everything about one file | `castle show HASH --json` |
| how big, how much metadata | `castle stats --json` |
| which tags exist | `castle tags --json` |
| version, paths, which optional tools are missing | `castle info --json` |
| duplicates, look-alike photos | `castle dups --json`, `castle dups --similar --json` |

- `TEXT` is SQLite FTS5 full-text syntax: `lease AND 2019`, `"exact phrase"`.
  It also matches book, comic and Office titles and authors, and audio
  titles, artists and albums. Restrict it with `title:WORD`, `author:WORD`
  (authors or artists) or `album:WORD`. See `doc` and `audio` in `show --json`.
- `castle find --artist quill --album harbour` matches literal substrings
  ignoring case. Any track artist or the album artist can match.
  Metadata alone still counts as `--no-text`.
- `--kind`: `image`, `video`, `audio`, `document`, `text`, `archive`, `other`.
  `--mime application/pdf --no-text` finds scans without text.
- `--after` / `--before` take ISO prefixes (`2019`, `2019-06-14`).
- `--near` takes `LAT,LON` or a place (`Paris, Texas`), within `--radius` km
  (default 5). Check `near_place` in the output: it is the place castle chose.
- `--path` matches any part of a source path, ignoring case: `--path taxes`
  also matches `taxes-old/`. Give the full folder path with a trailing `/`,
  and check the hits' `paths` before acting on them.
- `--path-glob` matches a whole source path against a glob, ignoring case:
  `*.jpg`, `*.{jpg,png}`, `*/2019/*.pdf`. `*` also crosses `/`. Paths are
  absolute: `notes.txt` matches nothing, `*/notes.txt` any file of that name.
- Filters combine; all must match. Details:
  https://buntec.github.io/castle/commands/#find

## Browse a read-only mount on Linux or macOS 27+

```sh
castle mount DIR --kind image --tag travel --after 2019
castle mount DIR 'invoice AND 2021' --path-glob '*.pdf'
castle mount DIR --layout tags=taxes,travel --tag family
```

- Use an existing empty directory outside the store. Linux needs fuse3.
  macOS uses the built-in NFS client and hides the mount from Finder’s sidebar.
  Run the command in the background and keep its PID. Wait for
  `mounted read-only at` on stderr before browsing. If the process exits
  first, report the error.
- To unmount, send SIGTERM to that process. On macOS this can interrupt
  active readers. After a crash use `fusermount3 -u DIR` on Linux. On macOS
  a watcher unmounts automatically.
- `--layout folders` (default) shows devices and source paths. `--layout tags`
  shows one flat folder per tag, with each file once per tag under its export
  name. Clashing names get hash suffixes. `--layout tags=taxes,travel` keeps
  only those folders, even when empty.
- Search text and `find` filters apply to both layouts. `--path` and
  `--path-glob` test each source path. Other filters such as `--tag` test
  its latest content.
- An empty result still mounts. Changes such as tagging update the listing.
  Other apps may cache copies that `castle remove` cannot erase.

## Acting on files

```sh
castle find --path /full/folder/ --hashes | castle tag taxes-2023 -
castle untag taxes-2023 HASH...
castle correct HASH --taken '2019-06-14 12:30' --location Lisbon   # one file per call
castle correct HASH --reset taken
castle find --tag 'lisbon 2019' --export ~/Desktop/lisbon            # all matches
castle export HASH... -o DIR
castle export --folder laptop:/full/folder -o DIR                     # DIR/folder/..., the tree as ingested
castle export --folder laptop:/full/folder --kind image -o out.zip    # or .tar.gz
castle open HASH... 2>/dev/null                                      # see below
castle find --mime application/pdf --no-text --hashes | castle ocr -
```

- `--hashes` prints full hashes, one per line. Only `tag`, `untag` and `ocr`
  read them from stdin with `-`; `export`, `open` and `remove` take hashes as
  arguments only (to export what `find` matches, use `find --export`).
- Run the same `find` with `--json` first to see what you will act on. If it
  matches nothing, the piped command fails with `no hashes given`.
- Tags ignore case, take no commas, at most 100 characters.
- To tag a folder you ingest, prefer `castle ingest --tag T DIR` (repeatable):
  it tags exactly the files it handles, including those already stored or
  unchanged since an earlier ingest, where `find --path` may match more.
- For a long or generated list, `find DIR -type f -print0 | castle ingest --paths-from -`
  ingests NUL-separated paths in one run with one lock and one summary.
  You can also use `--paths-from FILE` and combine either form with path arguments.
- For a mounted backup,
  `castle ingest /mnt/old/home --root-path /mnt/old --device old-disk`
  reads from the mount and records paths under `/home` on `old-disk`.
  `--root-path` requires `--device`, even for a `--dry-run` preview. Give the
  backup a distinct name. Using this machine's hostname merges matching
  backup paths with local files in Folders and in unchanged-file checks.
- `castle ingest --skip-dups DIR` omits new paths for content already stored.
  For identical new files, any one path can win. Skipped copies are hashed
  again on later runs. With `--skip-dups`, `--tag` applies only to new content.
  Add `--tag-dups` to tag existing content too, including unchanged files.
- Exports never overwrite: clashing names get a number. They keep the
  original name and mtime. Add `--json` to see what was written where.
- `export --folder DEVICE:PATH` writes a folder's whole tree (current
  contents; `--all-versions` adds older ones as `NAME-v1.EXT`). `find`'s
  filters narrow it, with `--text` for the text query. `DEVICE` is the
  `device` in `show --json`'s sources. With `-o` ending in `.zip`, `.tar.gz` or
  `.tgz` it writes that archive instead (never replacing an existing file).
- `open` prints the opened paths on stdout. The app it starts may keep
  castle's stderr open, so a run that captures stderr waits until the user
  quits the app: send stderr to `/dev/null` and check the exit status.
- `ocr` refuses files OCRed before and PDFs with text; photos read from stdin
  need `--images`.

## Reading the JSON

- stdout holds one JSON value on one line; notes stay on stderr. An error is
  a message on stderr, nothing on stdout, and a non-zero exit.
- `hash` identifies a file. Use the full hashes from the JSON in later
  commands. One file can have several source `paths`.
- Absent values are `null`. Ignore fields you do not know.
- `find`: `{"hits": [...], "truncated", "near_place"}`. A hit has `hash`,
  `size`, `kind`, `mime`, `taken_at`, `paths`, `tags`, `lat`, `lon`.
- `show` has no `paths`: it has `sources` (`device`, `path`) instead, plus
  `text`, `camera`, `name`, `stored_at` and where a date or place came from
  (`taken_source`, `location_corrected`).
- Paths and names that are not UTF-8: a field `X` (`path`, `name`,
  `stored_at`) shows each invalid byte as `\xNN`, which is ambiguous. When
  `X_hex` is present, it holds the exact bytes in hex; use it, not `X`, to
  rebuild the real path. Without `X_hex`, `X` is exact.
- `paths_hex` goes with the list `paths`, position by position: for each
  `null` in it, the path at that position in `paths` is exact. It is left out
  when every path is exact.
- All fields: https://buntec.github.io/castle/commands/#json-output
