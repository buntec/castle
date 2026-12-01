# Web UI

```sh
castle serve               # 127.0.0.1:8071 (or a free port), opens the browser
castle serve --port 9000
castle serve --no-open     # only print the link
castle serve --tailscale   # also on your tailnet, over HTTPS (see below)
```

`serve.port` and `serve.open_browser` in the [config file](config.md) set
defaults for `--port` and `--no-open`; `--open` overrides the latter.
`serve.theme` sets the default [theme](#theme), `serve.tailscale` whether it
serves the [tailnet](#over-tailscale) (`--no-tailscale` overrides it). To keep
it running, started at login, see [in the background](#in-the-background).

## What it does

- Searches with the same filters as `find`, plus a box drawn on the map, as a
  list, a grid of photo and video previews, a [map](#map), or by the
  [folders](#folders) files were ingested from.
- The list shows each file's name, *Taken* (capture time), *Added*, type and
  size. Click a column header to sort by it, as the sort control does.
- The list's *Thumbnails* switch adds a preview of each file. Off (the
  default), rows are compact and no previews are loaded.
- *Added* is when the content was first ingested (since its last `remove`),
  in the browser's local time: what `find --sort added` sorts by. The grid
  and map don't show it; a file's details do. (In [Folders](#folders),
  *Added* is per path.)
- A [timeline](#timeline) shows when the files found were taken; a period
  picked on it narrows the search.
- Shows photos, videos, audio and PDFs; downloads files under their original
  names, and [folders as zips](#download-as-zip).
- It changes the store in three ways only, in a file's details or for many
  files at once: tags, corrections, and [OCR](#ocr) of files never OCRed.
  It never changes or deletes files.
- Tags and corrections are logged under the device name of the machine running `serve`.
- Once running, while another castle command changes the store, the UI says so
  instead of waiting. Previews keep coming.

## Theme

The header's switch picks the colors: Light, Dark or System (the operating
system's setting, followed as it changes). Arrow keys move between them.

| the theme comes from                      | when                                 |
|-------------------------------------------|--------------------------------------|
| the choice made in this browser           | once one was made, System included   |
| `serve.theme` in the [config file](config.md) | until then                       |
| the system's setting                      | with neither                         |

- The choice is kept in the browser's `localStorage` (`castle-theme`), per
  browser and per address (`127.0.0.1:8071` and `localhost:8071` differ),
  beside the list/grid/map/folders view, the sort order, the list's
  thumbnails switch and the width of the details panel. The theme applies to
  the browser's other tabs at once; the others when a tab is opened or reloaded.
- These are UI preferences, not derived from stored files, so keeping them
  is no exception to `remove` leaving no copies behind.
- It is applied before the page is first drawn: a dark choice never flashes
  light while the UI loads.

## Timeline

Above the results, bars show how many files the search finds were taken in
each year, month or day. They count every file found, not just those shown,
and on the map only those with a location.

- Years by default; months once the dates searched span three years or
  less, days once they span two months or less.
- Click a bar to search that period, or drag across several: it fills
  *Taken from* and *Taken before*, as `find --after/--before`. The list,
  grid and map show only those files.
- *Show 2019* (or *All time*) widens the dates searched again.
- Keyboard: Tab to the bars, ← → pick one (Home, End), Shift with ← → several,
  Enter or Space searches them, Esc lets go, − widens.
- A capture time counts in the period its own digits say: local time, as the
  camera had it, whatever its UTC offset. `2019-12-31T23:30-05:00` is 2019.
- Files without a capture time are counted apart (*N without a date*), as are
  those whose time is less precise than the bars, such as a correction to
  just a year among months.
- Counted in the index, per request; only the counts reach the browser.
  They load again after a change to files or a Retry.

## Map

- The Map view shows the search results that have a location (up to 10,000)
  as points, grouped into numbered clusters where they crowd.
- Click a point to open the file, a cluster to zoom in on it. A cluster that
  zooming cannot split (files taken at one spot) lists its files below the map.
- Drag to move. Ctrl + scroll (⌘ + scroll on a Mac), a pinch on a trackpad or
  the + and − buttons zoom; arrow keys and + / − keys work too. On a touch
  screen, only the buttons and keys zoom.
- A plain scroll or two-finger swipe over the map scrolls the page, and a hint
  shows how to zoom.
- **Search a box**: drag a box to show only files taken in it. It fills
  *Within* (`south,west,north,east` in degrees; west > east crosses 180°).
- **Search a circle**: drag from the middle out. It fills *Near* and *Radius*.
- A new area replaces the one before, as does *Find nearby* in a file's
  details. The other filters still apply.
- Locations are personal data, so the map is offline: country outlines from
  Natural Earth are built into castle and drawn in the browser. The page asks
  nothing of any other server: no tiles, no CDN, no geocoding.
- Only the *Map* link in a file's details goes to OpenStreetMap, and only
  when clicked.

## Folders

The Folders view shows the paths files were ingested from, as folders, device
by device: the folders as they were on each machine.

- The top level is the device (`ingest --device`). Folders that hold nothing
  but one folder show as one row: `/home/sam/Pictures`, not one level each.
- A folder's contents load when it is opened, never the whole tree. A folder
  shows how many files it holds and their size, at every depth below it.
  Files come by name, 500 at a time (*Show 500 more*).
- A file shows its current content: what was last ingested from its path
  (after A, B, then A again: A). Click its name to open it.
- A path that had other content shows *N versions*. Open it to list them,
  newest first, each with *Added* (when this path first had it), *Modified*
  (the file's time then) and size. Click one to open it. Any content ever
  ingested from the path counts, even if it is also stored from another.
- The same content ingested from several paths is at each of them.
- Content that was [removed](commands.md#remove) leaves no trace here: its
  version simply disappears, and the one before it becomes the path's
  current content. A path with nothing else ingested disappears too.
- After a change to files (tags, corrections, OCR), what is open loads again
  in place: open folders, versions and pages of files stay open, and so do
  the file count and "No files match" until the new ones arrive.
- The search's filters apply: only files whose current content matches show,
  folders without any are hidden, and counts are of matches. *Path contains*
  tests each path itself, not the other paths of its content.
- The filter button of a folder (*Show only this folder*) sets *Path
  contains* to its path, ending in `/`.
- The download button of a folder or device (*Download as zip*) downloads it
  as a zip, as [`export --folder`](commands.md#--folder) writes one: rooted
  at the folder's name (a device's at the device's), each path's current
  content under its own name. [Below](#download-as-zip).
- The [timeline](#timeline) counts contents, so its numbers can differ from
  the tree's paths: content at two paths is one file there, two here.
- Paths that are not UTF-8 show their other bytes as `\xNN`; castle still
  tells them apart from a path with those characters.
- No picking files for a change to many at once in this view yet.

### Download as zip

- A dialog shows the zip's name, how many files it holds and their size
  before anything downloads. *Include earlier versions* adds each path's
  older contents, as `notes-v1.txt`, `notes-v2.txt`, ... (numbered oldest
  first; the current content keeps its name), and counts them.
- The search's filters apply as in the tree: paths whose current content
  matches, with all their versions when included.
- Names, times and what is stored or deflated are as `export --folder`'s zip
  (see [there](commands.md#--folder)); paths with a `.` or `..` part are left
  out, and the dialog says how many.
- The server makes the zip as it sends it: nothing is written to disk but the
  download itself. So the browser knows no total size, and can't resume a
  download that was cut off: it starts over.
- Closing the tab or cancelling the download stops the server's work.
- Stopping `serve` (Ctrl-C, `castle service`) gives downloads still running
  2 seconds, then cuts them off: the browser shows them as failed.
- The store is locked only to work out what goes in the zip, as for any
  page. Stored files never change, so an ingest can run while it downloads.
  A file [removed](commands.md#remove) meanwhile fails the download (the
  browser shows it as failed), rather than leaving it out silently.
- Over [Tailscale](#over-tailscale) it works the same, for signed-in devices.

## OCR

Reads the text of scanned PDFs and photos of documents, and makes it
searchable, as [`castle ocr`](commands.md#ocr) does.

- In a file's details: *OCR*, with the languages to read. Shown for PDFs
  without a text layer and photos (JPEG, PNG, TIFF, WebP, BMP, HEIC) never
  OCRed.
- For files picked in the results: *OCR*. Photos only if *Include photos*
  is ticked; PDFs with a text layer and files OCRed before are skipped, and
  the UI says which and why.
- Languages: those tesseract has installed (`tesseract --list-langs`); the
  default is `ocr.languages`. The server accepts no others.
- Requests return at once. Jobs run in the background, `ocr.jobs` at a time
  (default 1, see [config](config.md)); at most 500 wait, more are refused
  until some have run.
- A banner lists the jobs: waiting, running, done (text found or none),
  failed (and why) or cancelled. Cancel stops one; *Cancel waiting* all that
  wait. Stopping `serve` cancels them all.
- When a job is done, the search runs again and the file's details show its text.
- Each file is OCRed once: no re-OCR, see [metadata](metadata.md#ocr-only-once).
- Jobs run without the store lock, while other commands change the store,
  and keep their result under it, waiting up to 10 minutes for it. A file
  removed meanwhile is left alone.
- Jobs live in the server's memory: stopping `serve` stops them; nothing is
  kept of a job that did not finish.

## Changing many files at once

Like `castle find ... --hashes | castle tag X -`, for the files picked in the results.

| to pick              | list                     | grid                                 |
|----------------------|--------------------------|--------------------------------------|
| one file             | its checkbox             | its checkbox, or Ctrl/⌘/Shift-click  |
| a range              | Shift-click a checkbox   | Shift-click a checkbox or tile       |
| everything shown     | the header checkbox      | Select all                           |

- On the map: the files of a spot, listed below it, are picked as in the grid.
- Then: Add tags, Remove tags, Correct (taken time, location, or undo
  corrections), or [OCR](#ocr).
- A new search unpicks everything. Only files shown stay picked.
- Tags and corrections: one request, one write: all records under one lock,
  with one log sync. OCR is one request too, but each file's result is
  written when its job is done.
- The UI says how many files changed, how many already were as asked, and
  which could not be found (such as one removed meanwhile).
- Tag changes offer Undo, which changes back only the files that changed:
  one request per tag. If one fails, Undo can be tried again for the rest.
- Corrections of several files, and any tag change to 50 or more, ask once
  more first. OCR does not: it adds text, and only to files never OCRed.
- At most 10,000 files and 100 tags per change.

## Previews

| type                            | preview                               | needs         |
|---------------------------------|---------------------------------------|---------------|
| JPEG, PNG, GIF, WebP, TIFF, BMP | the photo                             |               |
| camera RAW                      | the largest JPEG embedded in the file |               |
| HEIC, AVIF                      | the photo                             | `ffmpeg` 8.1+ |
| videos                          | the frame at 1 s (or the first)       | `ffmpeg`      |

- Photos and RAW files up to 256 MiB. HEIC, AVIF and videos of any size:
  ffmpeg scales the frame down before castle sees it.
- RAW: CR2, CR3, NEF, ARW, DNG, PEF, RAF, ORF, RW2 and other TIFF-based ones.
- Videos: MP4, MOV, 3GP, MKV, WebM, AVI, WMV, MPEG, FLV.
- HEIC from phones is tiled: ffmpeg 7.1 and 8.0 read only untiled HEIC.
  With them, a tiled photo gets no preview rather than one of its tiles.
- A tiled photo's tiles are found with `ffprobe` (part of ffmpeg); its HDR
  gain map, tiled too in iPhone photos, is never taken for the photo.
- Made on request, never written to disk. ffmpeg pipes its frame to castle
  (at most 320 × 320 pixels).
- ffmpeg reads a file only as the type castle found, and no network.
- Photos a browser cannot show (HEIC, TIFF, RAW) show their preview in a
  file's details. So does a video the browser cannot play.
- A photo's details list up to 12 similar photos, closest first: those
  within the default `dups --similar` threshold (8 bits) of it. Not the
  whole transitive group `dups --similar` would show.
- The browser is told not to cache previews or files, so no copy outlives a `castle remove`.

## In the background

```sh
castle service install     # start now and at every login
castle service open        # open the UI in the browser, signed in
castle service status
castle service restart     # after an upgrade or a config change
castle service uninstall
```

| | macOS | Linux |
|-|-|-|
| runs as | launchd agent `com.castle.serve` | systemd user unit `castle-serve.service` |
| unit file | `~/Library/LaunchAgents/com.castle.serve.plist` | `~/.config/systemd/user/castle-serve.service`, under systemd's `XDG_CONFIG_HOME` if it has one |
| log | `~/Library/Logs/castle/serve.log` | `journalctl --user -u castle-serve.service` |

- It runs `castle serve` as your user. It reads the [config file](config.md)
  at each start: `castle service restart` applies a change.
- `--store` and `--config` given to `install` (or `CASTLE_STORE` and
  `CASTLE_CONFIG` set then) are kept in the unit, as are `PATH`, so tools
  like `tesseract` are found, and the XDG directories castle looks in (those
  not set then are not taken from systemd's environment either).
  Run `install` again to change them; `install --print` shows the unit.
- `install` refuses a store that is not there, and `[tools]` that are not.
  It keeps the path castle was run by, symlinks included
  (`~/.nix-profile/bin/castle` stays): run it from a castle that stays where
  it is, not a build directory.
- It listens on `serve.port` (8071 by default) and never on another port: if
  that is taken, it fails and says so in the log.
- It never opens a browser, and prints no sign-in link. It writes the link to
  `$XDG_STATE_HOME/castle/serve-url` (else `~/.local/state/castle/serve-url`),
  readable by you only, and removes it when it stops. `castle service open`
  opens it once the server has accepted its token, as the browser will. It
  runs the opener as [`castle open`](commands.md#export-open) does.
- The link changes at each start, as for any `serve`: after a restart or a
  reboot, sign in again with `castle service open`.
- `install` and `restart` wait up to 30 seconds for the service to be up and
  say `ready`. Otherwise (rebuilding the index, waiting for an ingest,
  failing) they say it is still starting; `status` and the log say why.
- After a failure it starts again: on macOS at most once a minute, on Linux
  after 10 seconds, giving up after 5 failures in 5 minutes. A store on a
  drive that is not mounted yet is a failure. `restart` and `install` try
  again at once.
- When stopped (`uninstall`, `install` again, logout, shutdown), OCR jobs stop
  as with Ctrl-C. It gets 45 seconds before it is killed.
- `uninstall` keeps the unit if the service could not be stopped, so it can
  be run again.
- With Home Manager, `programs.castle.service` installs it instead
  ([Home Manager](install.md#the-web-ui-in-the-background)): `install` and
  `uninstall` then refuse, `open`, `status` and `restart` work.
- With `serve.tailscale = true` in the config file, it serves the
  [tailnet](#over-tailscale) too, and removes its route when stopped. It shows
  no QR code: sign devices in with **Connect a device** in the UI.

## Over Tailscale

`castle serve --tailscale` serves the UI to your other devices (a phone, a
tablet, another computer) at `https://<machine>.<tailnet>.ts.net:<port>`, the
same port as on 127.0.0.1.

1. Install [Tailscale](https://tailscale.com) on this machine and the other
   devices. Turn on [MagicDNS](https://tailscale.com/kb/1081/magicdns) and
   [HTTPS certificates](https://tailscale.com/kb/1153/enabling-https) for the
   tailnet. castle runs the `tailscale` CLI: on `PATH`, or on macOS the one
   inside the Tailscale app.
2. Start `castle serve --tailscale`. It prints the tailnet URL once it is
   up and, in a terminal, a QR code that signs one device in.
3. In the UI on a device that is signed in (this machine's browser, say),
   choose the **Connect a device** button in the header. It shows a QR code
   and a code such as `ABCDE-FGHJK`.
4. On the new device, scan the QR code and press **Sign in**, or open the
   tailnet URL and type the code.

| one-time code             |                                               |
|---------------------------|-----------------------------------------------|
| works                     | once, for two minutes; **New code** makes another |
| typing                    | case, spaces and dashes don't matter; `O`, `I`, `L` count as `0`, `1`, `1` |
| opening the QR code's link | doesn't use it up: only **Sign in** does, so a link preview can't |
| signed in                 | for 400 days (a cookie), across restarts of `serve` |

- `castle serve --tailscale-reset` signs every device out, then exits: it
  makes a new login token, kept in `~/.local/share/castle/tailnet-token`
  (`$XDG_DATA_HOME/castle/`), outside the store. A running
  `castle serve --tailscale` takes the new token within a second: its
  devices are signed out without a restart.
- One token serves every store: a device signed in while one store is served
  on a port stays signed in when another store is served there.
- A device signed in on the tailnet can do what this machine's browser can,
  including making codes for other devices.
- With no `--port`, a taken 8071 means another port, and so another tailnet
  URL: set `--port` or `serve.port` for one that stays the same.

What `--tailscale` does with `tailscale serve`:

- It forwards HTTPS for the tailnet name and port to a second listener of
  castle's, on 127.0.0.1. Tailscale terminates TLS.
- It never replaces another route on that port, or shares the port: another
  path served there would share the UI's origin and see its cookie. Nor
  does it serve a port Funnel opens to the public internet; if Funnel is
  turned on for castle's port later, castle removes its route. castle keeps
  serving locally and says why: remove that route or choose another `--port`.
- If Tailscale isn't running, or the route disappears (Tailscale restarted),
  castle says so, keeps serving locally and tries again every 10 seconds.
- Stopping `serve` removes only the route castle created. A route left by a
  castle that was killed is recorded in `tailscale-routes/` beside the token,
  and the next start on that port replaces it.

## Security

- Answers only requests for `localhost`, `127.0.0.1` or `[::1]`.
- The printed link (for the [service](#in-the-background), the link file)
  carries a random token that signs a browser in until the server stops. Only signed-in browsers get the API.
- With `--tailscale`, the tailnet's listener answers only requests for the
  machine's tailnet name and port, and serves the API only to browsers
  signed in with a one-time code. That signs them in to the tailnet only, not
  on 127.0.0.1, and the startup link doesn't sign in there. The listeners are
  told apart by the connection, so no forwarded header is trusted.
- Codes are 10 random characters (50 bits), work once and briefly, and at most
  16 wait at once. The cookie (`__Host-castle_tailnet_<port>`) is
  `HttpOnly`, `Secure` and `SameSite=Strict`; its `__Host-` prefix keeps
  other paths and plain-HTTP services on the host from shadowing it.
- Browsers send a host's cookies to all its ports, so other HTTPS services on
  the machine's tailnet name (other `tailscale serve` ports) receive the
  tailnet cookie too. Only the machine's owner can add those; if one may be
  untrustworthy, `--tailscale-reset` after removing it.
- On exit (Ctrl-C, or SIGTERM as when the [service](#in-the-background)
  stops), castle removes its route before it stops listening, so the route
  never points at a port castle has let go. A second one stops at once and
  leaves the route, recorded for the next start on that port to replace.
- Changes, one file's or many at once, must also come from the UI's own page.
  That covers all three kinds: tags, corrections and starting or cancelling OCR.
- OCR runs `pdftoppm` and `tesseract` as other commands do: directly, never
  through a shell, each file read as the type castle found (HEIC by ffmpeg,
  local files only, no network). Languages must be ones tesseract has
  installed: they are passed to it as an argument.
- Files are shown inline only if they are images (not SVG), video, audio or
  PDF. Everything else is a download.
- The UI's own CSP allows requests only to castle itself (`default-src 'self'`).
- Every file except PDFs is served with a `sandbox` CSP. PDFs are not,
  because Chrome refuses to show sandboxed PDFs; its viewer runs PDF scripts
  apart from the page.
