# Metadata and OCR

What the index knows about each file, and where it comes from. Install a
missing tool, then run `castle reindex` to pick it up (`castle reindex --ocr`
for OCR).

## Text

- Text files, PDFs, DjVu and [OCRed](#ocr) photos are full-text indexed (FTS5,
  first 1 MiB of text per file).
- PDF text comes from `pdftotext` (poppler), DjVu from `djvutxt` (djvulibre).
- Without them, those files are stored and indexed without text.

## Photos

- Capture time, GPS and camera come from EXIF: JPEG, HEIC, TIFF, PNG, WebP
  and camera RAW files.
- RAW files get their own type, so `find --mime image/x-nikon-nef` finds them
  (`--kind image` too):

| type                    | format                  | EXIF from                    |
|-------------------------|-------------------------|------------------------------|
| `image/x-canon-cr2`     | Canon CR2               | TIFF structure               |
| `image/x-canon-cr3`     | Canon CR3               | `CMT1`, `CMT2`, `CMT4` boxes |
| `image/x-nikon-nef`     | Nikon NEF               | TIFF structure               |
| `image/x-sony-arw`      | Sony ARW                | TIFF structure               |
| `image/x-pentax-pef`    | Pentax PEF              | TIFF structure               |
| `image/x-samsung-srw`   | Samsung SRW             | TIFF structure               |
| `image/x-adobe-dng`     | DNG (any camera)        | TIFF structure               |
| `image/x-olympus-orf`   | Olympus / OM System ORF | TIFF with its own magic      |
| `image/x-panasonic-rw2` | Panasonic RW2           | TIFF with its own magic      |
| `image/x-fuji-raf`      | Fujifilm RAF            | embedded JPEG preview        |

- Other TIFF-based RAW files (Hasselblad, Leaf, Epson, …) are typed
  `image/tiff`, and their EXIF is read the same way.
- Tested with generated files of each format, checked against exiftool. Not
  read: Minolta MRW, Sigma X3F.
- Damaged EXIF (common in maker notes) keeps the fields that can be read.
- Of RAW files, the first 256 MiB are read for EXIF (cameras write it first).

## Similar photos

- Each photo gets a perceptual hash (64-bit pHash) for `dups --similar` and
  the web UI. Kept only in the index; `reindex` computes the same ones.
- Computed from the photo's web UI preview, upright: the photo types previews
  cover ([web UI](web-ui.md#previews)). JPEG, PNG, GIF, WebP, TIFF, BMP;
  RAW files by their embedded JPEG; HEIC and AVIF only with ffmpeg 8.1+
  (`ingest` and `reindex` say how many lacked ffmpeg, not how many met an
  older one).
  Not videos.
- Robust to resizing, re-encoding, brightness and small marks. Not to
  rotation, mirroring or large crops. Less reliable for graphics with large
  flat areas or regular patterns than for photos.
- How it works: the preview in 32 × 32 gray pixels, its discrete cosine
  transform in integers, one bit per low frequency (8 × 8) above their
  median. Groups are found by multi-index hashing, not by comparing every
  pair: 200,000 photos group in under a second at the default threshold.

## Videos

- Capture time, GPS and camera come from container tags (MP4, QuickTime, 3GP
  and other formats ffmpeg reads), via `ffprobe`. Without it,
  videos get no container metadata (filename dates still apply).
- Apple's local creation date is preferred. Otherwise the container's
  `creation_time` is used: UTC (shown with a `Z`), though some cameras write
  local time there.

## Dates from filenames

Photos and videos without a capture time in their metadata are dated from a
source filename like `IMG_20150614_123045.jpg` or `VID_20150614_123045.mp4`.

## OCR

Scanned PDFs have no text layer. `ingest` and `reindex` report how many they
found; `find --mime application/pdf --no-text` lists them.

OCR uses poppler (`pdfinfo`, `pdftoppm`) and `tesseract`, first 100 pages
of a PDF. Three ways to run it:

| how                                   | reads                                   |
|---------------------------------------|-----------------------------------------|
| `castle reindex --ocr`, `ingest --ocr` | every scanned PDF never OCRed           |
| [`castle ocr HASH...`](commands.md#ocr) | the scans and photos named              |
| the [web UI](web-ui.md#ocr)           | a file's details, or the files picked   |

- What is read: scanned PDFs (no text layer), and photos of documents:
  JPEG, PNG, TIFF, WebP, BMP, and HEIC (needs `ffmpeg`, 8.1+ for photos
  phones take, which are tiled). Photos are upright as their EXIF says, and
  at most 6000 pixels on each side, as a page is.
- Photos only when asked for: named on the command line, `castle ocr
  --images`, a photo's details, or *Include photos* for files picked in the
  UI. Never by `--ocr`: most photos show no text, and each takes seconds.
- Not read: PDFs with a text layer, DjVu, camera RAW, GIF, AVIF, other types.
- Languages: `--ocr-lang deu+eng` (`castle ocr --lang`, or a choice in the UI),
  else `ocr.languages` in the [config file](config.md) (default `eng`).
- OCR takes seconds per page, so results are kept in the store under `ocr/`.
  Later rebuilds reuse them, with or without `--ocr`. A result without text
  is kept too, so the file is not OCRed again.
- If a page fails, what was read is searchable but not kept; the next `--ocr`
  run retries. `castle ocr` and the UI keep nothing then.
- Pages and photos go to tesseract through a pipe, never through a file.

### OCR only once

A file is OCRed at most once: `castle ocr` and the UI refuse files with kept
OCR text.

- Known limitation: re-OCR (with other languages, say) is not supported.
  `replicate` copies kept OCR text only to stores that have none for that
  file, so a replica would keep the old text.
- To redo one by hand, in every store: delete its file under `ocr/`, run
  `castle reindex` (the index still has the old text, so a scan would look
  like a PDF with a text layer), then `castle ocr HASH`. For a scan,
  `castle reindex --ocr` does the last two at once.
