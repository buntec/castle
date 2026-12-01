# Config file

Optional. Sets defaults for flags so you need not repeat them.

## Where

| how                    | file                                      |
|------------------------|-------------------------------------------|
| `--config PATH`        | `PATH` (must exist, but for `config init`) |
| `CASTLE_CONFIG=PATH`   | `PATH` (must exist, but for `config init`) |
| default                | `$XDG_CONFIG_HOME/castle/config.toml`, else `~/.config/castle/config.toml` |

- The same on macOS and Linux (not `~/Library/Application Support`).
- A missing file at the default location means all defaults. One that cannot
  be read (permissions, a dangling symlink) is an error.
- An empty `CASTLE_CONFIG` or `CASTLE_STORE` counts as unset.
- `castle config init` writes a commented example there; it never replaces
  an existing file.
- With Home Manager, `programs.castle.settings` writes it
  ([Installing](install.md#home-manager)).
- `castle config` (or `config show`) prints each setting in effect, where it
  comes from (`default`, `file, line N`, `env`, `flag`) and the file in use.

## Precedence

Flag > environment variable > config file > built-in default.

## Settings

```toml
store = "~/archive/castle"   # --store, CASTLE_STORE [default: ~/.local/share/castle/store]

[ocr]
languages = ["deu", "eng"]   # --ocr-lang deu+eng [default: ["eng"]]
on_ingest = true             # ingest OCRs as with --ocr; --no-ocr turns it off [default: false]
jobs = 2                     # OCR jobs the web UI runs at once, 1 to 4 [default: 1]

[serve]
port = 8080                  # --port [default: 8071, or a free port if taken, but not for `castle service`]
open_browser = false         # --no-open (and --open) [default: true]
theme = "dark"               # the web UI's theme: "system", "light" or "dark" [default: "system"]
tailscale = true             # serve on the tailnet too: --tailscale, --no-tailscale [default: false]

[find]
limit = 100                  # --limit for a plain `find` [default: 50]

[tools]                      # absolute paths, used instead of looking them up on PATH
ffmpeg = "/opt/ffmpeg/bin/ffmpeg"
```

- `[tools]` takes `pdftotext`, `pdfinfo`, `djvutxt`, `ffprobe`, `ffmpeg`,
  `pdftoppm` and `tesseract`. Each must be an executable file, or every
  command (but `config`) stops with an error. Tools are run directly, never
  through a shell.
- OCR languages are checked against tesseract's installed language data when
  OCR runs: `tesseract --list-langs` lists them. They are the default of
  `castle ocr --lang` and of the web UI's OCR.
- `serve.theme` is a default: a theme picked in the web UI's header is kept
  by that browser and wins over it. See [web UI](web-ui.md#theme).
- `serve.tailscale`: see [web UI over Tailscale](web-ui.md#over-tailscale).
- `ocr.jobs`: each job keeps a core busy (tesseract runs single-threaded).
- `find.limit` does not apply to `--export`, `--paths`, `--hashes` and
  `--json`, which give all matches.

## Strict

- An unknown key, a wrong type or an invalid value is an error naming the
  file, line and key: a typo is never silently ignored.
- So an older castle refuses a file with settings that a newer one added.
- Paths may start with `~/` (your home directory); otherwise they must be
  absolute.

## What config cannot change

Config changes what castle does and where, never how stored bytes are read.
Nothing in it changes what `reindex` derives from the blobs and the log: no
text limits, hashing or extraction settings. OCR languages are allowed because
OCR text is kept in the store.

## replicate over SSH

The castle that `replicate HOST:PATH` runs on the other machine reads no
config file there (nor `CASTLE_CONFIG` or `CASTLE_STORE`): it writes to the
`PATH` given and looks tools up on its PATH. A config there cannot redirect or
break it.
