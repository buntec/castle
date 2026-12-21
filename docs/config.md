# Config file

Optional. Sets defaults for CLI flags so you do not have to repeat them.

## Where

| Source | Path |
|--------|------|
| `--config PATH` | `PATH` (must exist, except for `config init`) |
| `CASTLE_CONFIG=PATH` | `PATH` (must exist, except for `config init`) |
| Default | `$XDG_CONFIG_HOME/castle/config.toml`, else `~/.config/castle/config.toml` |

- Uses the same path on macOS and Linux (not `~/Library/Application Support`).
- A missing file at the default path uses built-in defaults; an unreadable file
  (bad permissions, dangling symlink) is an error.
- [`castle skill`](commands.md#skill) ignores the config file.
- An empty `CASTLE_CONFIG` or `CASTLE_STORE` counts as unset.
- `castle config init` writes a commented example file and never overwrites an
  existing one.
- With Home Manager, `programs.castle.settings` writes this file (see
  [Home Manager](install.md#home-manager)).
- `castle config` (or `config show`) prints every active setting, its source
  (`default`, `file, line N`, `env`, or `flag`), and the active file path.

## Precedence

CLI flag > environment variable > config file > built-in default.

## Settings

```toml
store = "~/archive/castle"   # --store, CASTLE_STORE [default: ~/.local/share/castle/store]

[ocr]
languages = ["deu", "eng"]   # --ocr-lang deu+eng [default: ["eng"]]
on_ingest = true             # enable --ocr on ingest; --no-ocr overrides [default: false]
jobs = 2                     # concurrent web UI OCR jobs, 1 to 4 [default: 1]

[serve]
port = 8080                  # --port [default: 8001, or a free port if taken, except for `castle service`]
open_browser = false         # --no-open / --open [default: true]
theme = "dark"               # "system", "light", or "dark" [default: "system"]
tailscale = true             # serve on the tailnet too: --tailscale / --no-tailscale [default: false]
allow_remove = false         # let the web UI delete files [default: true]

[find]
limit = 100                  # --limit for plain `find` [default: 50]

[backup]                     # for `castle backup` and `castle restore`
repository = "sftp:nas:/srv/restic"     # restic's --repo [default: restic's environment]
password_command = "pass show restic"   # restic's --password-command [default: restic's environment]

[tools]                      # absolute executable paths, overriding PATH lookup
ffmpeg = "/opt/ffmpeg/bin/ffmpeg"
```

- `[tools]` accepts `pdftotext`, `pdfinfo`, `djvutxt`, `ffprobe`, `ffmpeg`,
  `pdftoppm`, `tesseract`, `bsdtar`, and `restic`. Each must point to an executable
  file. Castle runs tools directly without a shell.
- A missing or non-executable tool configured in `[tools]` causes commands
  to fail even if they do not use that tool. The exceptions are `config`,
  `info`, `skill`, `replicate-receive` and all `service` subcommands except
  `service install`. Use `castle info` to find broken tool paths.
- `backup.repository` and `backup.password_command` are passed to restic as
  `--repo` and `--password-command`, overriding `RESTIC_REPOSITORY` and
  `RESTIC_PASSWORD_COMMAND` respectively. Unset, restic's own environment
  decides. A local repository path may start with `~/`. Restic refuses
  `--repo` with `RESTIC_REPOSITORY_FILE`, and `--password-command` with
  `RESTIC_PASSWORD_FILE`. See [Backups](backups.md).
- `ocr.languages` sets the default for `castle ocr --lang` and web UI OCR,
  validated against `tesseract --list-langs` when OCR runs.
- `ocr.on_ingest` also ticks *OCR new scans* in the web UI's
  [Add files](web-ui.md#adding-files) dialog by default.
- `ocr.jobs` sets web UI OCR concurrency; each job uses one core (Tesseract runs
  single-threaded).
- `serve.theme` is only the initial default; a theme chosen in the web UI header
  wins for that browser (see [Theme](web-ui.md#theme)).
- `serve.tailscale` serves the web UI on the tailnet as well as localhost (see
  [Over Tailscale](web-ui.md#over-tailscale)).
- `serve.allow_remove = false` hides the web UI's delete buttons and makes the
  server refuse deletions, on localhost and the tailnet alike (see
  [Deleting files](web-ui.md#deleting-files)). It has no CLI flag and does not
  affect `castle remove`.
- `find.limit` does not apply to `--export`, `--paths`, `--hashes`, or `--json`,
  which return all matches unless `--limit` is passed.

## Strict

- Unknown keys, wrong types, and invalid values fail with the file, line, and
  key name; typos are never silently ignored.
- Consequently, an older Castle refuses a config file using settings added in a
  newer version.
- Paths may start with `~/` (expanded to your home directory); otherwise they
  must be absolute.

## What config cannot change

Config controls what Castle does and where, never how stored bytes are
interpreted. Nothing in it may change what `castle reindex` derives from blobs
and the log (no knobs for text limits, hashing, or extraction). OCR languages
are allowed because OCR text is kept in `ocr/`.

## replicate over SSH

The remote `castle` started by `replicate HOST:PATH` reads no config file,
`CASTLE_CONFIG`, or `CASTLE_STORE`. It writes to the given `PATH` and looks up
tools on `PATH`, so a remote config cannot redirect or break replication.
