# Web UI

```sh
castle serve               # 127.0.0.1:8071 (or a free port), opens the browser
castle serve --port 9000
castle serve --no-open     # only print the link
```

## What it does

- Searches with the same filters as `find`, plus a box drawn on the map, as a
  list, a grid of photo and video previews, or a [map](#map).
- Shows photos, videos, audio and PDFs; downloads files under their original names.
- Its only changes to the store are tags and corrections, made in a file's
  details. It never changes or deletes files.
- Tags and corrections are logged under the device name of the machine running `serve`.
- Once running, while another castle command changes the store, the UI says so
  instead of waiting. Previews keep coming.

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
- The browser is told not to cache previews or files, so no copy outlives a `castle remove`.

## Security

- Answers only requests for `localhost`, `127.0.0.1` or `[::1]`.
- The printed link carries a random token that signs a browser in until the
  server stops. Only signed-in browsers get the API.
- Changes must also come from the UI's own page.
- Files are shown inline only if they are images (not SVG), video, audio or
  PDF. Everything else is a download.
- The UI's own CSP allows requests only to castle itself (`default-src 'self'`).
- Every file except PDFs is served with a `sandbox` CSP. PDFs are not,
  because Chrome refuses to show sandboxed PDFs; its viewer runs PDF scripts
  apart from the page.
