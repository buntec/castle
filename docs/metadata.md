# Metadata and OCR

Castle extracts metadata deterministically from stored bytes (plus saved OCR
text). After installing a new external tool, run `castle reindex` to extract the
newly available metadata (`castle reindex --ocr` for scanned PDFs).

## Text

- Plain text files, PDFs, DjVu files, and [OCRed](#ocr) photos are full-text indexed with SQLite FTS5 (first 1 MiB of text per file).
- PDF text requires `pdftotext` (poppler); DjVu text requires `djvutxt` (djvulibre).
- Without these tools, files are still stored and indexed, just without extracted text.

## Photos

- Capture time, GPS coordinates, and camera model come from EXIF in JPEG, HEIC, TIFF, PNG, WebP, and camera RAW files.
- RAW formats get distinct MIME types so you can filter by camera format (e.g. `find --mime image/x-nikon-nef`), as well as `--kind image`:

| MIME type | Format | EXIF source |
|-----------|--------|-------------|
| `image/x-canon-cr2` | Canon CR2 | TIFF structure |
| `image/x-canon-cr3` | Canon CR3 | `CMT1`, `CMT2`, `CMT4` boxes |
| `image/x-nikon-nef` | Nikon NEF | TIFF structure |
| `image/x-sony-arw` | Sony ARW | TIFF structure |
| `image/x-pentax-pef` | Pentax PEF | TIFF structure |
| `image/x-samsung-srw` | Samsung SRW | TIFF structure |
| `image/x-adobe-dng` | DNG (any camera) | TIFF structure |
| `image/x-olympus-orf` | Olympus / OM System ORF | TIFF with custom magic |
| `image/x-panasonic-rw2` | Panasonic RW2 | TIFF with custom magic |
| `image/x-fuji-raf` | Fujifilm RAF | Embedded JPEG preview |

- Other TIFF-based RAW files (Hasselblad, Leaf, Epson, etc.) are typed `image/tiff` and have their EXIF read the same way.
- Unsupported RAW EXIF: Minolta MRW, Sigma X3F. Each supported format is tested against generated fixtures verified with ExifTool.
- Partially damaged EXIF (common in maker notes) retains all readable fields.
- Castle reads up to the first 256 MiB of a RAW file for EXIF (cameras write EXIF near the start).

## Similar photos

- Photos receive a 64-bit perceptual hash (pHash) for `dups --similar` and the web UI. Hashes live only in the index and are recomputed identically by `reindex`.
- Computed from the upright preview for JPEG, PNG, GIF, WebP, TIFF, BMP, RAW (via embedded JPEG), and HEIC/AVIF (requires `ffmpeg` 8.1+; `ingest` and `reindex` report files skipped due to missing `ffmpeg`, not older versions). Videos are excluded. See [Previews](web-ui.md#previews).
- Robust to resizing, re-encoding, brightness shifts, and minor marks; not robust to rotation, mirroring, or heavy cropping. Less reliable on flat graphics or regular patterns than on photographs.
- Implementation: downscale preview to 32 × 32 grayscale, compute an integer 2D DCT, and set one bit per low-frequency (8 × 8) coefficient above the median. Multi-index hashing groups 200,000 photos in under a second at the default threshold without pairwise comparison.

## Videos

- Capture time, GPS coordinates, and camera model are read via `ffprobe` from container metadata (MP4, QuickTime, 3GP, and other formats supported by FFmpeg). Without `ffprobe`, videos get no container metadata (filename dates still apply).
- Apple's local creation date tag is preferred when present. Otherwise the container's `creation_time` is used as UTC (shown with `Z`), though some cameras write local time in that field.

## Dates from filenames

Photos and videos without an embedded capture time fall back to dates parsed
from source filenames such as `IMG_20150614_123045.jpg` or
`VID_20150614_123045.mp4`.

## OCR

Scanned PDFs lack a text layer. `ingest` and `reindex` report how many scanned
PDFs they encounter; `castle find --mime application/pdf --no-text` lists them.

OCR uses poppler (`pdfinfo`, `pdftoppm`) and `tesseract`, covering up to the
first 100 pages of a PDF:

| Method | Targets |
|--------|---------|
| `castle reindex --ocr`, `castle ingest --ocr` | All scanned PDFs not yet OCRed |
| [`castle ocr HASH...`](commands.md#ocr) | Specified scans and photos |
| [Web UI](web-ui.md#ocr) | Single file details or selected results |

- **Supported inputs:** scanned PDFs (no existing text layer) and photos of documents (JPEG, PNG, TIFF, WebP, BMP, and HEIC with `ffmpeg` 8.1+ for tiled phone photos). Photos are auto-oriented from EXIF and capped at 6000 px per side.
- **Photos are opt-in:** only OCRed when named on the CLI, with `castle ocr --images`, from a file's details, or with *Include photos* checked in the web UI. `--ocr` on `ingest`/`reindex` skips photos because most contain no text and each takes seconds.
- **Not OCRed:** PDFs that already have a text layer, DjVu, camera RAW, GIF, AVIF, and other formats.
- **Languages:** pass `--ocr-lang deu+eng` (`castle ocr --lang` or the web UI selector), or configure `ocr.languages` in the [config file](config.md) (default `eng`).
- **Cached in the store:** OCR results are saved under `ocr/` so future `reindex` runs reuse them without re-running Tesseract. Empty results are also saved so a file is not retried.
- **Failures:** if any PDF page fails during `--ocr`, text extracted from other pages is indexed temporarily but not saved under `ocr/`, so a later `--ocr` run retries it. `castle ocr` and the web UI discard partial results on error.
- Pages and images are piped directly to Tesseract without temporary files on disk.

### OCR only once

A file is OCRed at most once: `castle ocr` and the web UI refuse files that
already have saved OCR text.

- Re-OCRing (for example with different languages) is not built in, because `replicate` only copies `ocr/` files that are missing on the destination and would leave old text on replicas.
- To redo OCR manually across every store: remove the file under `ocr/`, run `castle reindex` (so the index drops the old text), and run `castle ocr HASH` (for a scanned PDF, `castle reindex --ocr` combines the last two steps).
