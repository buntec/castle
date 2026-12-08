# Metadata and OCR

Castle extracts metadata deterministically from stored bytes (plus saved OCR
text). After installing a new optional tool, run `castle reindex` to pick up the
new metadata (`castle reindex --ocr` for scanned PDFs).

## Text

- Plain text files, PDFs, DjVu files, [EPUBs and MOBIs](#books-epub-mobi),
  [Office and OpenDocument files](#office-documents), and [OCRed](#ocr)
  photos are full-text indexed with SQLite FTS5 (first 1 MiB of
  text per file).
- PDF text requires `pdftotext` (poppler); DjVu text requires `djvutxt`
  (djvulibre).
- Without them, those files are still stored and indexed without extracted text.

## Photos

- Capture time, GPS coordinates, and camera model come from EXIF in JPEG, HEIC,
  TIFF, PNG, WebP, and camera RAW files.
- RAW formats get distinct MIME types so you can filter by format
  (`find --mime image/x-nikon-nef`), as well as `--kind image`:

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

- Other TIFF-based RAW files (Hasselblad, Leaf, Epson, etc.) are typed
  `image/tiff` and have their EXIF read the same way.
- Tested with generated fixtures checked against ExifTool. Unsupported RAW EXIF:
  Minolta MRW, Sigma X3F.
- Partially damaged EXIF (common in maker notes) keeps all readable fields.
- Castle reads up to the first 256 MiB of a RAW file for EXIF (cameras write
  EXIF near the start).

## Similar photos

- Each photo gets a 64-bit perceptual hash (pHash) for `dups --similar` and the
  web UI. Kept only in the index and recomputed identically by `reindex`.
- Computed from the upright preview for JPEG, PNG, GIF, WebP, TIFF, BMP, RAW
  (via embedded JPEG), and HEIC/AVIF (requires `ffmpeg` 8.1+; `ingest` and
  `reindex` report files skipped due to missing `ffmpeg`, not older versions).
  Videos are excluded. See [Previews](web-ui.md#previews).
- Robust to resizing, re-encoding, brightness shifts, and small marks; not
  robust to rotation, mirroring, or large crops. Less reliable for graphics with
  flat areas or regular patterns than for photographs.
- Implementation: downscale preview to 32 × 32 grayscale, compute an integer 2D
  DCT, and set one bit per low-frequency (8 × 8) coefficient above their median.
  Multi-index hashing groups 200,000 photos in under a second at the default
  threshold without pairwise comparison.

## Videos

- Capture time, GPS coordinates, and camera model come from container metadata
  via `ffprobe` (MP4, QuickTime, 3GP, and other FFmpeg formats). Without
  `ffprobe`, videos get no container metadata (filename dates still apply).
- Apple's local creation date is preferred when present. Otherwise the
  container's `creation_time` is used as UTC (shown with `Z`), though some
  cameras write local time there.

## Documents

Documents get a date, so they work with `find --after`/`--before`,
`--sort taken`, the web UI's [timeline](web-ui.md#timeline) and its *Date*
column, like photos and videos. Sources, first match wins:

| Source | Documents | `taken_source` |
|--------|-----------|----------------|
| The publication day in an ebook's metadata ([below](#books-epub-mobi)) | EPUB, MOBI | `metadata` |
| A date in a source filename ([below](#dates-from-filenames)) | All: PDF, DjVu, Office, OpenDocument, EPUB, MOBI, … | `filename` |
| `CreationDate` in the PDF's Info dictionary, via `pdfinfo` (poppler) | PDFs | `metadata` |
| The creation date in an Office document's metadata ([below](#office-documents)) | DOCX, XLSX, PPTX, ODT, ODS, ODP, … | `metadata` |

- A date someone put in a file name (`2019-06-14 lease.pdf`) is usually the
  document's own date; a PDF's `CreationDate` is often when it was scanned or
  exported, and an Office document's creation date may be its template's,
  so the name wins. A book's publication day was set by its
  publisher, so it wins over a name, as metadata does for photos and videos.
- Without `pdfinfo`, PDFs get no metadata date; `ingest` and `reindex` report
  how many files went without, and filename dates still apply.
- The PDF date keeps its offset from UTC when it gives one (`Z`, `+02:00`);
  without one it is local time, as in EXIF. A date without a time is a day
  (`2019-06-14`).
- Ignored rather than guessed: unparseable dates, a year or month without a
  day, dates before 1993 (when PDF appeared; often zero timestamps such as
  1970-01-01) and after 2100.
- Not read: XMP metadata, other document types' own metadata (besides
  [EPUB and MOBI](#books-epub-mobi) and [Office](#office-documents)), dates in the text.
- [`correct --taken`](commands.md#correct) overrides any of them; `show` still
  shows what the file says.

## Books (EPUB, MOBI)

EPUB 2 and 3 files are read without external tools:

- **Text:** the chapters in reading order (`META-INF/container.xml` → the
  package document (OPF) → its spine), tags, scripts and styles dropped,
  entities decoded, paragraphs kept, capped at 1 MiB like other text.
- **Metadata** from the OPF's Dublin Core elements:

| Field | From |
|-------|------|
| title | `dc:title` (EPUB 3: the one refined as `main`, else the first) |
| authors | `dc:creator` without a role or with role `aut` (not illustrators, editors, …) |
| published | `dc:date`: EPUB 2's `opf:event="publication"`, else one without an event; never a modification date |
| language, publisher | `dc:language`, `dc:publisher` |
| isbn | A `dc:identifier` that is an ISBN (labelled as one, or 13 digits starting 978/979) with a valid check digit; stored as digits |
| identifier | The book's own identifier (the OPF's `unique-identifier`, else the first) when it is not an ISBN: a UUID, a URL |
| subjects | Every `dc:subject` |
| description | `dc:description`, markup removed |

- **Search:** title and authors are in the full-text index next to the text,
  so `castle find lighthouse` finds a book by its title too;
  `title:lighthouse` or `author:quill` (FTS5 column filters) search only
  those. `--no-text` still lists books whose chapters gave no text.
- **Shown** by `castle show` (and `doc` in its [JSON](commands.md#json-output)),
  and in the web UI's file details.
- **Date:** a publication date that names a day becomes the book's
  [date](#documents) (`taken_source` `metadata`); the time and offset of a
  date-time are dropped, as they are an artefact of the tool that wrote them
  and could shift the day. A year or month alone (`2014`, `2014-03`) is kept
  as *published* but does not become a date: castle does not invent a day.
  Years before 1450 (`0101-01-01` often stands for unknown) and after 2100 are
  ignored.
- **Not read:** DRM-protected chapters (listed in `META-INF/encryption.xml`;
  such a book has metadata but no text), covers, the table of contents
  outside the spine. A malformed EPUB just gets what could be read.
- **Limits:** each zip entry may inflate to 16 MiB and a whole book to 64 MiB
  (zip bombs); the OPF and the container to 4 MiB.

### MOBI, AZW, AZW3

Kindle and Mobipocket books (`.mobi`, `.azw`, `.azw3`, `.prc`: Palm
databases of type `BOOKMOBI`, MIME type `application/x-mobipocket-ebook`)
are read without external tools too, into the same fields:

- **Text:** the book's HTML, decompressed (none, PalmDOC or HUFF/CDIC),
  decoded (CP1252 or UTF-8), then made plain text as for EPUB. A book with
  both a MOBI 7 and a KF8 (AZW3) part gives KF8's text (MOBI 7's if KF8's
  cannot be read), without its stylesheets. KF8's text is in the order the
  file stores it, which is the reading order of its files but not always
  of the pieces within one. Capped at 1 MiB.
- **Metadata** from the MOBI header and its EXTH records:

| Field | From |
|-------|------|
| title | EXTH 503 (updated title), else the MOBI header's full name |
| authors | Every EXTH 100 |
| published | EXTH 106; a day becomes the book's date, as for EPUB |
| language | EXTH 524, else the header's locale (`en`, `de`, …) |
| publisher | EXTH 101 |
| isbn | EXTH 104, if its check digit is right |
| identifier | The ASIN: EXTH 113, else 504 |
| subjects | Every EXTH 105 |
| description | EXTH 103, markup removed |

- **Not read:** the text of DRM-encrypted books (they have metadata but no
  text), Topaz (`.azw` with a `TPZ` header) and PalmDOC (`TEXtREAd`) files,
  covers, the table of contents. A malformed book just gets what could be
  read.
- **Limits:** 1 MiB a record, 32 MiB of HTML a book; HUFF/CDIC
  dictionaries 16 MiB, their expanded phrases 32 MiB.

## Office documents

Office Open XML (Word, Excel, PowerPoint: `.docx`, `.xlsx`, `.pptx`, their
templates and macro-enabled variants) and OpenDocument files (`.odt`, `.ods`,
`.odp`, their templates, …) are read without external tools. The legacy
binary formats (`.doc`, `.xls`, `.ppt`) get no text or metadata.

- **Type:** told from the zip's entries: OpenDocument's `mimetype` entry, or
  the main part's type in OOXML's `[Content_Types].xml` (so a `.dotx` is a
  `…wordprocessingml.template`, a `.docm` an
  `application/vnd.ms-word.document.macroEnabled.12`). All are `--kind
  document`.
- **Text**, capped at 1 MiB like other text:

| Format | Text |
|--------|------|
| Word | The body's paragraphs and tables, text boxes, then footnotes, endnotes, headers and footers; not text deleted or moved away (tracked changes; moved text is read where it went) or field codes |
| PowerPoint | Each slide's text in the presentation's order, followed by its speaker notes; not slide numbers and other fields |
| Excel | Each sheet in the workbook's order: its name, then the text of its cells (shared, inline and formula strings), a row per line; numbers are left out |
| OpenDocument | `content.xml`: headings, paragraphs, lists, table cells (spreadsheets' cells as shown, numbers included), slides and notes; not comments or tracked deletions |

- **Metadata**, shown and searched as for [books](#books-epub-mobi):

| Field | OOXML (`docProps/core.xml`) | OpenDocument (`meta.xml`) |
|-------|------|------|
| title | `dc:title` | `dc:title` |
| authors | `dc:creator` (split at `;`) | `meta:initial-creator`, else `dc:creator` (who last saved it) |
| language | `dc:language` | `dc:language` |
| subjects | `dc:subject`, then `cp:keywords` (split at `,` and `;`) | `dc:subject`, then each `meta:keyword` (split likewise) |
| description | `dc:description` | `dc:description` |
| created | `dcterms:created` | `meta:creation-date` |
| modified | `dcterms:modified` | `dc:date` |

- **Date:** the creation date becomes the document's [date](#documents)
  (`taken_source` `metadata`) unless a source filename has one. It keeps its
  offset from UTC when it gives one (OOXML's are UTC, `Z`); OpenDocument's
  have none and are local time. Dates before 1984 are ignored: no Office
  document is older, so they are zero dates (1601, 1899, 1900, 1904, 1970,
  1980). The modification date is shown but never becomes the date.
- **Not read:** password-protected OpenDocument files' encrypted parts (as
  listed in `META-INF/manifest.xml`: such a file has no text, and no
  metadata if that is encrypted too; password-protected OOXML files are not
  zips and get neither), embedded objects and images, comments, extended
  properties (`docProps/app.xml`: company, page counts), legacy binary
  formats, flat XML OpenDocument (`.fodt`). A malformed file just gets what could be read.
- **Limits:** as for [EPUB](#books-epub-mobi): 16 MiB per zip entry, 64 MiB per
  file, 4 MiB for metadata and relationship parts.

## Dates from filenames

Photos and videos without a capture time in their metadata, and
[documents](#documents) without a publication day in theirs (all but some
EPUBs and MOBIs), get dates parsed from source filenames such as
`IMG_20150614_123045.jpg`, `VID_20150614_123045.mp4` or
`2019-06-14 lease.pdf`. If several names of the same content have dates, the
first one ingested wins.

## OCR

Scanned PDFs have no text layer. `ingest` and `reindex` report how many they
found; `castle find --mime application/pdf --no-text` lists them.

OCR uses poppler (`pdfinfo`, `pdftoppm`) and `tesseract`, covering up to the
first 100 pages of a PDF:

| Method | Targets |
|--------|---------|
| `castle reindex --ocr`, `castle ingest --ocr` | Every scanned PDF never OCRed |
| [`castle ocr HASH...`](commands.md#ocr) | Named scans and photos |
| [Web UI](web-ui.md#ocr) | A file's details or selected results |

- **Supported inputs:** scanned PDFs (no text layer) and photos of documents
  (JPEG, PNG, TIFF, WebP, BMP, and HEIC with `ffmpeg` 8.1+ for tiled phone
  photos). Photos are upright per EXIF and capped at 6000 px per side.
- **Photos are opt-in:** only when named on the CLI, with `castle ocr --images`,
  in a photo's details, or with *Include photos* checked in the web UI. `--ocr`
  on `ingest`/`reindex` skips photos because most have no text and each takes
  seconds.
- **Not OCRed:** PDFs with a text layer, DjVu, camera RAW, GIF, AVIF, and other
  types.
- **Languages:** pass `--ocr-lang deu+eng` (`castle ocr --lang` or the web UI
  selector), or set `ocr.languages` in the [config file](config.md) (default
  `eng`).
- **Saved in the store:** results live under `ocr/` so later `reindex` runs
  reuse them. Empty results are saved too so files are not retried.
- **Failures:** if a page fails during `--ocr`, text from other pages is indexed
  temporarily but not saved under `ocr/`, so the next `--ocr` run retries.
  `castle ocr` and the web UI keep nothing on failure.
- Pages and images pipe directly to Tesseract without temporary files on disk.

### OCR only once

A file is OCRed at most once: `castle ocr` and the web UI refuse files that
already have saved OCR text.

- Re-OCRing (e.g. with different languages) is not supported, because
  `replicate` copies `ocr/` files only where absent and would leave old text on
  replicas.
- To redo OCR manually in every store: delete the file under `ocr/`, run
  `castle reindex` (so the index drops the old text), then run
  `castle ocr HASH` (for a scanned PDF, `castle reindex --ocr` does the last two
  at once).
