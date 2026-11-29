# Metadata and OCR

What the index knows about each file, and where it comes from. Install a
missing tool, then run `castle reindex` to pick it up (`castle reindex --ocr`
for OCR).

## Text

- Text files, PDFs and DjVu are full-text indexed (FTS5, first 1 MiB of text per file).
- PDF text comes from `pdftotext` (poppler), DjVu from `djvutxt` (djvulibre).
- Without them, those files are stored and indexed without text.

## Photos

- Capture time, GPS and camera come from EXIF.
- HEIC is verified; EXIF inside camera RAW files is untested.
- Camera RAW files are photos: CR2, CR3, RAF, ORF and RW2 by their own
  type; NEF, ARW, DNG, PEF and other TIFF-based ones as `image/tiff`.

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

- `castle reindex --ocr` OCRs them with poppler (`pdfinfo`, `pdftoppm`) and `tesseract`,
  first 100 pages each. `ingest --ocr` does the same for new content.
- Languages: `--ocr-lang deu+eng` (default `eng`).
- OCR takes seconds per page, so results are kept in the store under `ocr/`.
  Later rebuilds reuse them, with or without `--ocr`.
- To redo a file: delete its file under `ocr/`, then `castle reindex --ocr`.
- If a page fails, what was read is searchable but not kept; the next `--ocr`
  run retries.
- DjVu scans are not OCRed yet.
