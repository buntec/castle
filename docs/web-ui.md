# Web UI

```sh
castle serve               # 127.0.0.1:8071 (or a free port), opens the browser
castle serve --port 9000
castle serve --no-open     # only print the link
```

## What it does

- Searches with the same filters as `find`, as a list or a grid of photo and video previews.
- Shows photos, videos, audio and PDFs; downloads files under their original names.
- Its only changes to the store are tags and corrections, made in a file's
  details or to many files at once. It never changes or deletes files.
- Tags and corrections are logged under the device name of the machine running `serve`.
- Once running, while another castle command changes the store, the UI says so
  instead of waiting. Previews keep coming.

## Changing many files at once

Like `castle find ... --hashes | castle tag X -`, for the files picked in the results.

| to pick              | list                     | grid                                 |
|----------------------|--------------------------|--------------------------------------|
| one file             | its checkbox             | its checkbox, or Ctrl/⌘/Shift-click  |
| a range              | Shift-click a checkbox   | Shift-click a checkbox or tile       |
| everything shown     | the header checkbox      | Select all                           |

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
- Every file except PDFs is served with a `sandbox` CSP. PDFs are not,
  because Chrome refuses to show sandboxed PDFs; its viewer runs PDF scripts
  apart from the page.
