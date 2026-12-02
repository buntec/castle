# Config file

The config file is optional and sets defaults for CLI flags.

## Where

| Source | Path |
|--------|------|
| `--config PATH` | `PATH` (must exist, except for `config init`) |
| `CASTLE_CONFIG=PATH` | `PATH` (must exist, except for `config init`) |
| Default | `$XDG_CONFIG_HOME/castle/config.toml`, otherwise `~/.config/castle/config.toml` |

- Uses the same path on macOS and Linux (not `~/Library/Application Support`).
- A missing file at the default location uses built-in defaults; an unreadable file (bad permissions, dangling symlink) is an error.
- An empty `CASTLE_CONFIG` or `CASTLE_STORE` is treated as unset.
- `castle config init` writes a commented example file and refuses to overwrite an existing one.
- With Home Manager, `programs.castle.settings` generates this file (see [Home Manager](install.md#home-manager)).
- `castle config` (or `castle config show`) prints every active setting, its source (`default`, `file, line N`, `env`, or `flag`), and the config file path.

## Precedence

CLI flag > environment variable > config file > built-in default.

## Settings

```toml
store = "~/archive/castle"   # --store, CASTLE_STORE [default: ~/.local/share/castle/store]

[ocr]
languages = ["deu", "eng"]   # --ocr-lang deu+eng [default: ["eng"]]
on_ingest = true             # enable --ocr during ingest; --no-ocr overrides [default: false]
jobs = 2                     # concurrent web UI OCR jobs, 1–4 [default: 1]

[serve]
port = 8080                  # --port [default: 8071, or a free port if taken, except for `castle service`]
open_browser = false         # --no-open / --open [default: true]
theme = "dark"               # "system", "light", or "dark" [default: "system"]
tailscale = true             # --tailscale / --no-tailscale [default: false]

[find]
limit = 100                  # --limit for plain `find` [default: 50]

[tools]                      # absolute executable paths, overriding PATH lookup
ffmpeg = "/opt/ffmpeg/bin/ffmpeg"
```

- `[tools]` accepts `pdftotext`, `pdfinfo`, `djvutxt`, `ffprobe`, `ffmpeg`, `pdftoppm`, and `tesseract`. Every configured path must point to an executable file, or all commands except `config` fail immediately. Tools are executed directly, never through a shell.
- `ocr.languages` sets the default for `castle ocr --lang` and web UI OCR. Languages are validated against `tesseract --list-langs` when OCR runs.
- `ocr.jobs` controls web UI concurrency; each job uses one core (Tesseract runs single-threaded).
- `serve.theme` is only the initial default; a theme selected in the browser takes precedence (see [Theme](web-ui.md#theme)).
- `serve.tailscale` enables serving over a tailnet (see [Over Tailscale](web-ui.md#over-tailscale)).
- `find.limit` applies only to table output; `--export`, `--paths`, `--hashes`, and `--json` return all matches unless `--limit` is passed explicitly.

## Strict

- Unknown keys, wrong types, and invalid values fail with the file, line, and key name—typos are never silently ignored.
- Consequently, an older Castle refuses a config file that uses settings added in a newer version.
- Paths may start with `~/` (expanded to the home directory); all other paths must be absolute.

## What config cannot change

Config controls behavior and locations, never how stored bytes are interpreted.
Nothing in it may change what `castle reindex` derives from blobs and the log
(no knobs for text limits, hashing, or extraction). OCR languages are allowed
because OCR output is stored persistently in `ocr/`.

## replicate over SSH

The remote `castle` started by `replicate HOST:PATH` ignores remote config files,
`CASTLE_CONFIG`, and `CASTLE_STORE`. It writes directly to the `PATH` argument
and resolves tools from `PATH`, so a remote config cannot redirect or break
replication.
