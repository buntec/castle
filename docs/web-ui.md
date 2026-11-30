# Web UI

```sh
castle serve               # 127.0.0.1:8071 (or a free port), opens the browser
castle serve --port 9000
castle serve --no-open     # only print the link
```

`serve.port` and `serve.open_browser` in the [config file](config.md) set
defaults for `--port` and `--no-open`; `--open` overrides the latter.

## What it does

- Searches with the same filters as `find`, plus a box drawn on the map, as a
  list, a grid of photo and video previews, or a [map](#map).
- A [timeline](#timeline) shows when the files found were taken; a period
  picked on it narrows the search.
- Shows photos, videos, audio and PDFs; downloads files under their original names.
- Its only changes to the store are tags and corrections, made in a file's
  details or to many files at once. It never changes or deletes files.
- Tags and corrections are logged under the device name of the machine running `serve`.
- Once running, while another castle command changes the store, the UI says so
  instead of waiting. Previews keep coming.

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
- Drag to move, scroll or use + and − to zoom; arrow keys and + / − work too.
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

## Changing many files at once

Like `castle find ... --hashes | castle tag X -`, for the files picked in the results.

| to pick              | list                     | grid                                 |
|----------------------|--------------------------|--------------------------------------|
| one file             | its checkbox             | its checkbox, or Ctrl/⌘/Shift-click  |
| a range              | Shift-click a checkbox   | Shift-click a checkbox or tile       |
| everything shown     | the header checkbox      | Select all                           |

- On the map: the files of a spot, listed below it, are picked as in the grid.
- Then: Add tags, Remove tags, or Correct (taken time, location, or undo corrections).
- A new search unpicks everything. Only files shown stay picked.
- One request, one write: all records under one lock, with one log sync.
- The UI says how many files changed, how many already were as asked, and
  which could not be found (such as one removed meanwhile).
- Tag changes offer Undo, which changes back only the files that changed:
  one request per tag. If one fails, Undo can be tried again for the rest.
- Corrections of several files, and any change to 50 or more, ask once more first.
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

## Security

- Answers only requests for `localhost`, `127.0.0.1` or `[::1]`.
- The printed link carries a random token that signs a browser in until the
  server stops. Only signed-in browsers get the API.
- Changes, one file's or many at once, must also come from the UI's own page.
- Files are shown inline only if they are images (not SVG), video, audio or
  PDF. Everything else is a download.
- The UI's own CSP allows requests only to castle itself (`default-src 'self'`).
- Every file except PDFs is served with a `sandbox` CSP. PDFs are not,
  because Chrome refuses to show sandboxed PDFs; its viewer runs PDF scripts
  apart from the page.
