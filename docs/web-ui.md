# Web UI

```sh
castle serve               # listens on 127.0.0.1:8071 (or a free port) and opens the browser
castle serve --port 9000
castle serve --no-open     # print the sign-in URL without opening a browser
castle serve --tailscale   # also serve over HTTPS on your tailnet (see below)
```

Defaults can be set in the [config file](config.md) via `serve.port`,
`serve.open_browser` (overridden by `--open`/`--no-open`), `serve.theme`, and
`serve.tailscale` (overridden by `--tailscale`/`--no-tailscale`). To run it
automatically at login, see [In the background](#in-the-background).

## What it does

- Searches using all `castle find` filters—plus map bounding boxes—across four views: list, thumbnail grid, [map](#map), and [folders](#folders).
- The list shows filename, *Taken*, *Added*, type, and size, with clickable column headers for sorting. An optional *Thumbnails* toggle enables inline row previews (off by default to keep rows compact and avoid loading thumbnails).
- *Added* shows when the content was first ingested (since its last `remove`) in browser local time, matching `find --sort added`. (In [Folders](#folders), *Added* is per source path.)
- A [timeline](#timeline) charts capture dates across matching files and lets you click or drag to narrow the date range.
- Displays photos, videos, audio, and PDFs inline, downloads individual files under their original names, and exports [folders as zips](#download-as-zip).
- The web UI can only mutate the store in three ways—single-file or bulk: tags, corrections, and [OCR](#ocr) of un-OCRed files. It never modifies or deletes stored files.
- Tags and corrections are logged under the hostname of the machine running `serve`.
- If another Castle command locks the store for writing, the UI reports that the store is busy instead of hanging; previews continue serving.

## Theme

The header switcher chooses between Light, Dark, and System (follows OS theme
changes live). Arrow keys navigate the switcher.

| Priority | Source |
|----------|--------|
| 1 | Browser choice (once explicitly set, including System) |
| 2 | `serve.theme` in the [config file](config.md) |
| 3 | Operating system preference |

- Saved in browser `localStorage` (`castle-theme`), per browser and origin (`127.0.0.1:8071` and `localhost:8071` are separate), alongside view mode, sort order, thumbnail toggle, and details-panel width. Theme changes sync immediately across open tabs; other UI preferences apply on load.
- Because these are purely UI preferences (not derived from store content), they do not violate `remove`'s no-leftover-copies guarantee.
- Applied before first paint to prevent light flashes in dark mode.

## Timeline

Bars above the results show how many matching files were taken in each year,
month, or day (counting all matches, not just the visible page; in Map view,
counting only located files).

- Displays years by default, switches to months for ranges of 3 years or less, and days for 2 months or less.
- Click a bar or drag across a range to set *Taken from* and *Taken before* (matching `find --after`/`--before`). Click *Show 2019* or *All time* to widen again.
- **Keyboard:** `Tab` to focus bars, `←`/`→` (`Home`/`End`) to move, `Shift+←`/`→` to select a range, `Enter`/`Space` to apply, `Esc` to clear, `-` to widen.
- Dates are bucketed by their recorded local digits regardless of UTC offset (`2019-12-31T23:30-05:00` counts in 2019).
- Files with no capture date, or with coarser precision than the active bar scale (e.g. a year-only correction in month view), are counted separately.
- Computed in SQLite per query; only aggregate counts are sent to the browser.

## Map

- Plots up to 10,000 matching files that have GPS coordinates, clustering nearby points into numbered markers.
- Click a point to inspect the file, or a cluster to zoom in. Clusters that cannot split further (co-located files) list their files below the map.
- Drag to pan. Zoom with `Ctrl`+scroll (`⌘`+scroll on macOS), trackpad pinch, `+`/`-` buttons, or arrow and `+`/`-` keys. Plain scroll scrolls the page. (On touch screens, use the buttons or keys to zoom.)
- **Search a box:** drag a rectangle to filter by bounding box (*Within*: `south,west,north,east`, supporting antimeridian wrap when `west > east`).
- **Search a circle:** drag outward from a center point to set *Near* and *Radius*.
- Drawing a new area (or clicking *Find nearby* in a file's details) replaces the previous area filter while preserving other filters.
- Fully offline: Natural Earth country outlines are embedded in the binary and rendered locally—no tile servers, CDNs, or external geocoding.
- Only the *Map* link inside a file's details panel opens OpenStreetMap, and only when clicked.

## Folders

Shows ingested source paths organized into a directory tree per device,
preserving each machine's original hierarchy.

- Top-level entries are devices (`ingest --device`). Single-child directory chains collapse into one row (e.g. `/home/sam/Pictures`).
- Folders load lazily on expand, displaying recursive file counts and total size. Files sort alphabetically in pages of 500 (*Show 500 more*).
- Each file shows its current content (the most recently ingested version at that path). Paths with multiple historical contents show *N versions*, expandable newest first with *Added*, *Modified*, and size.
- Content ingested from multiple paths appears at each path.
- [Removed](commands.md#remove) content vanishes from the tree, exposing any prior version as current (or removing the path if none remain).
- After tags, corrections, or OCR complete, open folders and version lists refresh in place.
- Active search filters apply to each path's current content, hiding empty folders; *Path contains* matches each path directly.
- Each folder has a *Show only this folder* filter button (sets *Path contains* to `<path>/`) and a *Download as zip* button ([below](#download-as-zip)).
- Because the [timeline](#timeline) counts unique content hashes, its totals can differ from folder path counts when duplicates exist across paths.
- Non-UTF-8 bytes render as `\xNN`, while Castle still distinguishes them internally from literal `\xNN` strings.
- Bulk selection is not yet available in Folders view.

### Download as zip

- Displays a confirmation dialog with archive name, file count, and total size before starting. *Include earlier versions* adds prior versions as `notes-v1.txt`, `notes-v2.txt`, etc. (oldest first; latest keeps the original name).
- Respects active search filters (matching paths include all versions when *Include earlier versions* is enabled).
- Naming, timestamps, and compression match [`export --folder`](commands.md#--folder) zip archives; skipped `.` / `..` paths are reported in the dialog.
- Streams the zip directly to the HTTP response without writing temporary files on the server. Consequently, browsers do not receive a `Content-Length` and cannot resume interrupted downloads.
- Closing the tab or canceling the download stops server work immediately. Shutting down `serve` gives active downloads a 2-second grace period before aborting them.
- Holds the store lock only while resolving the file list, not while streaming. Concurrent ingests are safe; if a queued file is [removed](commands.md#remove) mid-stream, the download fails loudly rather than silently omitting it.
- Works identically over [Tailscale](#over-tailscale) for signed-in devices.

## OCR

Extracts searchable text from scanned PDFs and photos of documents, matching
[`castle ocr`](commands.md#ocr).

- **Single file:** click *OCR* in the details panel (available for scanned PDFs without a text layer and supported photo formats that have not been OCRed).
- **Bulk selection:** click *OCR* in the selection bar. Photos require ticking *Include photos*; ineligible files (existing text layer, already OCRed, unsupported format) are skipped and reported.
- **Languages:** defaults to `ocr.languages` and accepts only languages installed in Tesseract (`tesseract --list-langs`).
- **Background queue:** requests return immediately and run up to `ocr.jobs` workers concurrently (default 1; see [Config file](config.md)). Up to 500 jobs may queue at once.
- **Status banner:** tracks queued, running, completed, failed, and canceled jobs, with per-job cancel and *Cancel waiting*. Stopping `serve` cancels all queued and running jobs; nothing is persisted for unfinished jobs.
- Completed jobs automatically refresh the search results and details panel.
- Files are OCRed at most once (see [OCR only once](metadata.md#ocr-only-once)).
- OCR runs unlocked so other commands can write to the store; saving each result acquires the exclusive lock (waiting up to 10 minutes) and silently discards results if the file was removed meanwhile.

## Changing many files at once

Bulk operations work on files selected in List, Grid, or Map-cluster results:

| Selection | List | Grid |
|-----------|------|------|
| Single file | Checkbox | Checkbox, or `Ctrl`/`⌘`/`Shift`-click |
| Range | `Shift`-click checkbox | `Shift`-click checkbox or tile |
| All visible | Header checkbox | *Select all* |

- Available actions: **Add tags**, **Remove tags**, **Correct** (capture time, location, or reset), and **[OCR](#ocr)**.
- Starting a new search clears the selection; only visible items stay selected.
- Tag and correction batches commit atomically under a single store lock and log sync. OCR queues one request, writing each file's result as its job finishes.
- Reports counts of modified, already-matching, and missing (e.g. concurrently removed) files.
- Tag changes offer **Undo**, reverting only the files that actually changed (one request per tag; retryable if partially failed).
- Multi-file corrections and tag edits affecting 50+ files require confirmation. OCR does not, since it only adds text to un-OCRed files.
- Limits: up to 10,000 files and 100 tags per batch.

## Previews

| Type | Preview source | Requires |
|------|----------------|----------|
| JPEG, PNG, GIF, WebP, TIFF, BMP | Decoded photo | — |
| Camera RAW | Largest embedded JPEG | — |
| HEIC, AVIF | Decoded photo | `ffmpeg` 8.1+ |
| Videos | Frame at 1 s (or first frame) | `ffmpeg` |

- Standard photos and RAW files are supported up to 256 MiB. HEIC, AVIF, and videos have no size cap because `ffmpeg` downscales before piping to Castle.
- Supported RAW formats: CR2, CR3, NEF, ARW, DNG, PEF, RAF, ORF, RW2, and other TIFF-based RAWs. Supported video containers: MP4, MOV, 3GP, MKV, WebM, AVI, WMV, MPEG, FLV.
- Phone HEIC photos are tiled; `ffmpeg` 7.1 and 8.0 only decode untiled HEIC and produce no preview rather than a cropped tile. `ffprobe` detects tile structure and skips iPhone HDR gain maps.
- Generated on demand in memory (max 320 × 320 px via pipe from `ffmpeg`) and never cached on disk. `ffmpeg` is restricted to the detected format with networking disabled.
- Formats browsers cannot render natively (HEIC, TIFF, RAW, unsupported video codecs) display their preview in the details panel.
- A photo's details panel shows up to 12 closest similar photos within the default 8-bit pHash threshold (direct neighbors, not the full transitive `dups --similar` component).
- Responses send `Cache-Control: no-store` so browser caches do not retain copies after `castle remove`.

## In the background

```sh
castle service install     # install and start now (runs at login)
castle service open        # open the UI signed in
castle service status
castle service restart     # apply an upgrade or config change
castle service uninstall
```

| | macOS | Linux |
|-|-------|-------|
| Service | launchd agent `com.castle.serve` | systemd user unit `castle-serve.service` |
| Unit file | `~/Library/LaunchAgents/com.castle.serve.plist` | `~/.config/systemd/user/castle-serve.service` (or systemd's `XDG_CONFIG_HOME`) |
| Logs | `~/Library/Logs/castle/serve.log` | `journalctl --user -u castle-serve.service` |

- Runs `castle serve` under your user account and reads the [config file](config.md) on every start.
- `install` captures `--store`, `--config` (or `CASTLE_STORE`/`CASTLE_CONFIG`), `PATH`, and active XDG variables into the unit definition. Re-run `install` to update them, or `install --print` to inspect the unit.
- `install` verifies that the store and configured `[tools]` exist and records the invoked binary path (preserving symlinks like `~/.nix-profile/bin/castle`). Install from a permanent binary path, not a build directory.
- Always binds `serve.port` (default 8071) strictly—if the port is taken, it fails and logs the error rather than picking a random port.
- Never auto-opens a browser. Instead it writes the session sign-in URL to `$XDG_STATE_HOME/castle/serve-url` (fallback `~/.local/state/castle/serve-url`) with `0600` permissions and deletes it on stop. `castle service open` verifies the server accepts the token and launches the browser like [`castle open`](commands.md#export-open). Each restart rotates the token.
- `install` and `restart` wait up to 30 seconds for readiness; if still initializing (e.g. reindexing or waiting on an ingest), check `castle service status` and the logs.
- Auto-restarts on failure (macOS: throttled to once per minute; Linux: 10-second delay, stopping after 5 failures in 5 minutes—e.g. if an external drive is unmounted). `restart` or `install` retries immediately.
- On stop, active OCR jobs are canceled with a 45-second shutdown timeout. `uninstall` keeps the unit file if stopping fails so you can retry cleanly.
- If managed by Home Manager (`programs.castle.service`, see [Home Manager](install.md#the-web-ui-in-the-background)), `install` and `uninstall` are refused while `open`, `status`, and `restart` work normally.
- Setting `serve.tailscale = true` in config enables [Tailscale](#over-tailscale) on the service (removing the route on stop). Use **Connect a device** in the UI to sign in mobile or remote devices.

## Over Tailscale

`castle serve --tailscale` exposes the web UI to other devices on your tailnet
at `https://<machine>.<tailnet>.ts.net:<port>` (matching the local port).

1. Install [Tailscale](https://tailscale.com) on the host and client devices, and enable [MagicDNS](https://tailscale.com/kb/1081/magicdns) and [HTTPS certificates](https://tailscale.com/kb/1153/enabling-https) for your tailnet. Castle invokes `tailscale` from `PATH` (or the macOS Tailscale app bundle).
2. Run `castle serve --tailscale`. When ready, it prints the HTTPS URL and (in a terminal) a one-time sign-in QR code.
3. To add more devices later, open **Connect a device** in the header of a signed-in session to generate a fresh QR code and short code (e.g. `ABCDE-FGHJK`).
4. On the new device, scan the QR code and tap **Sign in**, or visit the URL and enter the code.

| One-time code | Behavior |
|---------------|----------|
| Lifetime | Single-use, valid for 2 minutes (**New code** generates another) |
| Input | Ignores case, spaces, and dashes; maps `O`/`I`/`L` to `0`/`1`/`1` |
| Link previews | Opening the QR URL does not consume the code—only clicking **Sign in** does |
| Session | 400-day cookie, persists across `serve` restarts |

- `castle serve --tailscale-reset` rotates the signing key in `~/.local/share/castle/tailnet-token` (`$XDG_DATA_HOME/castle/`), immediately signing out every tailnet device within a second (no restart needed).
- The token is shared across stores on the same machine, so a device signed in on a port stays signed in if you serve a different store on that port.
- Signed-in tailnet devices have the same capabilities as the local browser, including generating codes for additional devices.
- Set `--port` or `serve.port` to keep a stable tailnet URL if port 8071 might be occupied.

How `--tailscale` manages `tailscale serve`:

- Forwards HTTPS on `<machine>.<tailnet>.ts.net:<port>` to a dedicated local listener on `127.0.0.1` (Tailscale terminates TLS).
- Never overwrites or shares an existing route on that port (sharing an origin would expose the auth cookie), and refuses ports exposed publicly via Tailscale Funnel (removing its route if Funnel is enabled later). Local serving continues with a warning.
- If Tailscale is offline or drops the route, Castle keeps serving locally and retries every 10 seconds.
- Clean exit removes only Castle's route. Routes left behind by a killed process are tracked in `tailscale-routes/` next to the token and cleaned up on the next start on that port.

## Security

- The local listener accepts only `localhost`, `127.0.0.1`, or `[::1]` `Host` headers.
- Local API access requires the random per-run token embedded in the startup link (or `serve-url` file).
- The tailnet listener accepts only the machine's `<machine>.<tailnet>.ts.net:<port>` host and authenticates solely via one-time codes—the local startup token does not grant tailnet access, and listeners are distinguished by socket rather than forwarded headers.
- One-time codes have 50 bits of entropy (10 characters), expire quickly, and cap at 16 pending codes. Tailnet session cookies (`__Host-castle_tailnet_<port>`) are `HttpOnly`, `Secure`, and `SameSite=Strict`.
- Because browsers scope cookies by host rather than port, other HTTPS services on the same tailnet hostname receive the cookie. Only the machine owner can configure `tailscale serve` routes; run `--tailscale-reset` if you ever remove an untrusted service.
- On `Ctrl-C` or `SIGTERM`, Castle removes its Tailscale route before closing the listener so the port cannot be rebound behind the route. A second signal exits immediately, leaving the route recorded for cleanup on next start.
- All mutating API requests (tags, corrections, OCR start/cancel) require same-origin verification from the UI page.
- OCR executes `pdftoppm`, `tesseract`, and `ffmpeg` directly without a shell, using validated language names and local-only input with networking disabled.
- Only images (excluding SVG), video, audio, and PDFs render inline; all other file types force download.
- The UI serves with `Content-Security-Policy: default-src 'self'`. Inline files add a `sandbox` CSP directive except for PDFs (Chrome refuses to display sandboxed PDFs, and its viewer isolates PDF scripts).
