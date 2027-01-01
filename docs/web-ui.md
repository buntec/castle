# Web UI

```sh
castle serve               # 127.0.0.1:8001 (or a free port), opens the browser
castle serve --port 9000
castle serve --no-open     # print the sign-in link without opening a browser
castle serve --tailscale   # also serve over HTTPS on your tailnet (see below)
```

Defaults can be set in the [config file](config.md) via `serve.port`,
`serve.open_browser` (overridden by `--open`/`--no-open`), `serve.theme`,
`serve.tailscale` (overridden by `--tailscale`/`--no-tailscale`), and
`serve.allow_remove` ([Deleting files](#deleting-files)). To keep it
running at login, see [In the background](#in-the-background).

### Choosing the port

- The default is 8001. If it is taken (`kubectl proxy` uses 8001 too), a plain
  `castle serve` picks a free port, and [`castle service`](#in-the-background)
  fails.
- Choose another for one start with `--port`, or for every start in the
  [config file](config.md). The service reads only the config file: run
  `castle service restart` after changing it.

  ```toml
  [serve]
  port = 9000
  ```

- The port is part of the address, also [on the tailnet](#over-tailscale). On a
  new port, bookmarks and home-screen apps of the old one stop working, view
  settings saved in the browser start fresh, and browsers must sign in again.
- Castle 0.16.0 and earlier used 8071. Set `port = 8071` to keep that address.
  If Castle was killed on the old port, its Tailscale route may be
  [left over](#remove-a-leftover-route).

## What it does

- Searches with all `find` filters plus a map bounding box, across four views:
  list, thumbnail grid, [map](#map), and [folders](#folders).
- The list shows name, *Date*, *Added*, type and size. Click a column header
  to sort. A *Thumbnails* toggle adds row previews (off by default to keep
  rows compact and skip preview loads).
- *Artist* matches part of any track artist's name or the album artist's name.
  *Album* matches part of the album title. Both ignore case, treat punctuation
  literally and combine with each other and the other filters.
- Text search includes audio titles, artists and albums. Try `title:rain`,
  `author:robin` or `album:sky`. Audio with only metadata still matches
  *Without text*.
- The *Glob* switch next to *Path contains* makes it *Path matches*: a glob
  the whole path must match, as [`find --path-glob`](commands.md#--path-glob)
  (`*.jpg`, `*/2019/*.pdf`). An invalid pattern shows an error under the field.
- Where files of mixed kinds are shown (list, folders, filters, timeline, bulk
  *Correct*), a file's date is called *Date*.
- Details show *Taken* for photos and videos and *Date* for documents and
  audio. They indicate when a date comes from the file name or a correction.
- Details for books, comics and Office documents include the title, authors,
  publisher and other metadata ([books](metadata.md#books-epub-mobi),
  [comics](metadata.md#comics-cbz-cbr), [Office](metadata.md#office-documents)).
- [Audio details](metadata.md#audio) show the title, artists, album, album
  artist, track and disc (such as *3 of 12*), release date, genres, composers,
  comment and duration when available. *Released* keeps the precision of the
  tag. A full release date sets *Date*. With only a year or month, or no
  release date, *Date* can come from the file name.
- *Added* is when the content was first ingested (since its last `remove`) in
  browser local time, matching `find --sort added`. (In [Folders](#folders),
  *Added* is per source path.)
- A [timeline](#timeline) charts dates across matching files; clicking
  or dragging narrows the date range.
- Displays photos, videos, audio, and PDFs inline, downloads individual files
  under their original names, and exports [folders as zips](#download-as-zip).
- Changes the store in five ways only: [adds files](#adding-files) dropped or
  picked in the browser (as `castle ingest`), and, for single files or in
  bulk, tags, corrections, [OCR](#ocr) of un-OCRed files, and
  [deleting files](#deleting-files) (unless turned off). Never modifies stored
  files.
- Logs tags and corrections under the hostname of the machine running `serve`,
  and added files under the device named in the dialog. Tags given while
  [adding files](#adding-files) are the exception: they go in that device's
  log, as `ingest --device X --tag` puts them.
- Explanations of fields and options (date formats, what a checkbox does) are
  in info tips: hover, focus, or tap the ⓘ next to a label.
- If another Castle command holds the write lock, reads wait briefly (about
  500 ms) before the UI reports that the store is busy. Previews keep working.

## Duplicates

- *Identical files* opens by default. It shows content ingested from several
  paths, ordered by space saved.
- Choose *Similar photos* to compare previews in groups, as in
  `castle dups --similar`. The largest groups come first, with the largest
  file first in each group. Each preview shows the file name,
  folder, size and the number of bits that differ from the first photo's
  perceptual hash. Tiles also show the date taken (including corrections),
  whether the photo has a location or tags, and how many other paths it has.
  Check each group before deleting. Burst shots can match, and a chain of
  matches can put very different photos at opposite ends of a group.
- Move *Similarity threshold* with the mouse or arrow keys (0–16, default 8).
  Lower is stricter. Try 4 for resizes and re-encodes, or 10–12 for crops
  and edits. Higher values can include unrelated photos and take longer to
  search. The URL keeps the view, threshold and page.
- Castle keeps the last grouping in memory to speed up paging. Changing the
  threshold or adding or deleting photos can require a new search. Only one
  grouping runs at a time, and you can edit the store while it runs.
- Use *Next* and *Previous* to browse 25 groups at a time. Each group shows
  up to 40 photos and reports how many were omitted. Click a photo to open
  its details. On the photo you want to keep, choose *Select others* to
  uncheck it and check the other **shown** photos in that group. Other
  groups keep their selections.

## Scanning pages

Scan needs an existing store. If your first scan will be the first file
in Castle, run [`castle ingest`](commands.md#ingest) on an empty folder
to create the store. Open the web UI and choose **Scan** beside
**Add files**. One scan can hold [several documents](#several-documents-in-one-scan).
Each document becomes one PDF.

| Where you want to review and save | How to start |
| --- | --- |
| Computer with a webcam | Run `castle serve` and choose **This camera** in the browser it opens. |
| Phone | [Sign in over Tailscale](#over-tailscale) on the phone, open **Scan** and choose **This camera**. This gives the phone full access to Castle. |
| Computer using a phone camera | Choose **Use phone** on the computer and [pair the phone](#use-a-phone-as-the-desktop-camera). The phone only needs permission to send pages. |

### Scan a stack on a table

Mount a phone above the table, pair it with the computer and change the paper
under it. You don't have to touch the phone again until the stack is done.

| Set up | How |
| --- | --- |
| Stand | Point the phone's rear camera straight down. Mount it as low as you can with a margin around your largest sheet. Plug it in. |
| Light | Use bright, even light from the side. Keep lamps from reflecting in the paper and the phone's shadow off it. |
| Background | Lay the paper on something dark, plain and matt. |
| Screen lock | Castle [keeps the screen awake](#watch-the-paper-not-the-phone). If it still dims, turn off the phone's power saving and set a longer auto-lock time. |

Keys in the phone panel on the computer:

| Key | Action |
| --- | --- |
| Space | Take a page |
| N | Start a [new document](#several-documents-in-one-scan) with the next page, or cancel that |
| Ctrl+Z or Command+Z | Undo, for example the last page |

If Space presses a button instead, click an empty spot in the panel.

1. [Pair the phone](#use-a-phone-as-the-desktop-camera). Lay down a sheet and
   move the stand until the panel says **Ready**. If it adds **OCR may miss
   text**, move the phone closer or raise the resolution in its
   **Camera settings**.
2. Press Space, or turn on [**Auto capture**](#auto-capture-with-a-phone) and
   hold each page still. Change the sheet when you hear the
   [rising notes](#watch-the-paper-not-the-phone). With Auto capture, leave the
   table empty for a second between sheets that look alike.
3. Press N before the first page of the next document. If you forget, go on and
   [split the scan](#several-documents-in-one-scan) afterwards.
4. After the first few pages, open a thumbnail and zoom in on the smallest
   print. At the end, [check every page](#reviewing-a-scan) while you still
   have the paper in front of you, and retake blurred ones.
5. Choose **Save**. Read the document [beside the form](#check-the-pages-while-saving)
   while you enter a name or try **Suggest name**, and check the destination.
   For text you can search and select, tick **Save as searchable PDF** and
   compare **Recognized text** with the paper. This sends the PDF to the
   computer running Castle for [temporary processing](#scan-privacy).
6. Choose **Save and continue** and repeat step 5 for each document. On the
   last one, **Save and scan next** goes on with another stack. **Save**
   finishes, and the phone [stays paired](#connection-and-pairing-time) for later.

For example, scan 10 pages in one go. With N before pages 4 and 8 you get three
PDFs with 3, 4 and 3 pages.

Before a large batch, check **About** for
[Poppler and Tesseract](install.md#optional-tools) if you want searchable PDFs.

### Capturing pages

- Choose **This camera** and allow camera access. On a phone, open Castle
  [over HTTPS](#over-tailscale) and scan directly with the rear camera.
  On desktop, Castle requests the last camera you chose if available.
- **Camera settings** lets you change camera, request a resolution (the
  browser picks the closest available size), mirror the preview, set a
  three-second manual timer or use the torch on supported devices.
- Show a light sheet against a darker background. Leave space around
  all four edges. The grey dashed guide means **Searching**. The outline
  turns amber for **Adjust** and green for **Ready**. Follow the hint
  to improve framing, focus or lighting. **Page ≈** estimates the pixels
  across and down the sheet. If OCR may miss text, move closer or try a
  higher resolution. These estimates never disable manual capture.
- Turn on **Auto capture** to take a page after holding it steady for
  about a second. Switch it off to pause and back on to resume. Castle
  can recognize a different layout or substantially different text
  across a sheet, even when the lines stay in place. Short letters,
  repeated forms and changes to a few words may look identical.
  Show a darker background for a second between such sheets or use
  **Capture**. Keep fingers at the edges and check the page count.
  If the page moves or the light changes at the shutter, follow the
  hint and hold steady for a few seconds while Castle retries.
- Choose **Capture** or press Space with the preview focused. The strip
  shows pages in their current order. If there’s no outline on a manual shot,
  auto capture switches off to avoid a duplicate. Turn it back on for
  the next page. Rotate the phone before capturing and
  wait for the preview to settle. Mirroring leaves the capture unchanged.
- If the camera stops, check the browser and system camera permissions,
  connect a camera, close other camera apps and choose **Retry**.
  If the default camera is busy, choose another in **Camera settings**.
  Hiding the tab pauses the camera. Returning to the tab restarts it.
- The browser captures full video frames, usually as JPEG. With **This camera**,
  pages stay in this tab until you request a name, prepare a searchable
  PDF or save. See [Scan privacy](#scan-privacy). Detection
  always compares small previews locally in memory. A scan can hold 100
  pages or 128 MiB of originals across all its documents, whichever comes
  first. Saving a document makes room for more. In a Chromium
  test with a synthetic 4K document and varying camera noise, 28–36 noisy
  pages fit. Lower the resolution to fit more pages. Each frame can be up
  to 16 megapixels.
  Castle remembers your desktop camera choice, last preset and **Sounds**
  switch in this browser. It keeps no drafts. Closing the scanner asks
  before discarding pages and undo history. Reloading or leaving the site
  loses the scan.

### Several documents in one scan

Split a scan while you take the pages, or afterwards in the strip.

| To | Do this |
| --- | --- |
| Start a document while scanning | Press N or choose **Next document** before its first page. The strip shows **Next page: Doc 2**. Do it again to cancel. |
| Split a document | Open any page, then choose the scissors between two thumbnails. |
| Merge two documents | Open any page, then choose the arrow between them. |
| Move a page to the next or previous document | [Drag it](#reviewing-a-scan) or press Alt and Left or Right arrow. |

- N works wherever Space takes a picture: with the camera preview focused, or
  in the phone panel. It leaves **Auto capture** and the phone connection alone.
- N during a shot, including a running timer, applies to the page after it.
  The strip shows **After this page** until the shot is done. For documents of
  one page, press N once for each, even while the last page is still on its way.
- Undoing the first page of a document keeps the split for the next shot.
- **Insert** and **Retake** keep the page in the document you are looking at.
- Deleting or moving the last page of a document removes that document.
- [Saving](#saving-a-scan) goes through the documents one by one.

### Use a phone as the desktop camera

1. Run `castle serve --tailscale` or use the [background service](#in-the-background)
   with `serve.tailscale = true`. Put both devices on the
   [same tailnet](#over-tailscale). Enable MagicDNS and HTTPS certificates.
   Sign in on the desktop. The desktop can use localhost.
   The phone needs the HTTPS address. A localhost-only server cannot pair.
2. **Scan** opens on **This camera** until a phone is paired. If the desktop
   asks for camera access, you can deny it and still choose **Use phone**.
   Scan that QR code with the phone and choose **Request pairing**. The code works once
   and expires in two minutes. Keep it private. The phone page clears
   the invitation from its address bar, but a QR reader may keep a history.
   If you started Castle in a terminal, its QR code signs a device in.
   Use the **Scan** code here.
3. Compare the six characters on both screens. Choose **Approve** only
   for your own matching phone. Otherwise cancel pairing.
   Allow the camera on the phone. This code gives no store access.
   **Connect a device** is separate and grants full access.
4. When the desktop shows **Phone connected**, press Space in the phone
   panel or choose **Capture** on either device. Both use the phone's
   3-second timer if enabled. Space still activates a focused button.
   To scan without touching either device, turn on
   [**Auto capture**](#auto-capture-with-a-phone) on the desktop or the phone.
5. Listen for the [sound](#watch-the-paper-not-the-phone) or wait for the
   receipt before the next shot. Until the page arrives, Castle ignores Space
   and **Undo** and **Save** are unavailable. A shutter request expires four
   seconds after you press Space if the phone misses it. You hear the low notes. If the desktop reports a paused camera
   or an error, check the phone before trying again.
6. Review and arrange pages on the desktop. The phone counts successful
   transfers, including replacements. The desktop shows the current page
   count. Opening a page pauses the phone. **Insert** and **Retake** allow
   one manual shot. When the camera is ready, press Space or choose
   **Capture**. **Back** resumes continuous scanning and **Auto capture**,
   if it was on.
7. Close the scanner when you are done. The phone
   [stays paired](#connection-and-pairing-time) for the next scan.

#### Watch the paper, not the phone

With the phone [on a stand](#scan-a-stack-on-a-table), the computer tells you
when to change the page.

| Sound on the computer | Meaning |
| --- | --- |
| Two short notes going up | The page arrived. Move the next one into view. |
| Two long, low notes going down | A page was declined, or a shot or transfer failed. Check the screen before moving the page. |

- A failed transfer that Castle retries makes the low sound once. The rising
  notes follow if the page arrives after all.
- **Sounds** in the phone panel turns them off or on. Turning it on plays the
  rising notes as a test. This browser remembers the choice. If the browser
  blocks sound, click anywhere in the scanner. Castle skips sounds that were
  blocked instead of playing them late.
- The phone panel shows the last received capture as the camera saw it, with
  its detected outline. Check the focus and all four edges. **No outline**
  means Castle keeps the full frame until you crop it. After **Undo** or
  **Delete**, the panel shows the capture received before it.
- The phone's screen stays awake from the first camera picture until the scanner
  closes, including while you review or save on the computer. A camera error,
  hiding the tab or 30 seconds without contact with the computer also lets it
  sleep. It stays awake again once the camera is back.
- Below the phone's status, the panel repeats its guidance, such as
  **Hold still**, **Ready** or **Remove or replace the page**. If the camera
  fails, it says what to do on the phone. The phone sends only which of these
  messages applies, never pictures or other text.
- The guidance and the dot before it have a color you can see from the table:
  - Green: ready, or done with this page. Remove or replace it.
  - Yellow: adjust the page, camera or light, or hold still.
  - Gray: no page found yet, or no guidance available.
  - Red: the camera doesn't work. Follow the message.
- If the screen still dims, tap the phone page once. Some browsers don't
  support this or refuse it to save power. Then turn off power saving and set a
  longer time under **Auto-Lock** (iPhone and iPad) or **Screen timeout**
  (Android) in the phone's display settings while you scan. A locked phone stays
  paired. Unlock it to go on.

#### Auto capture with a phone

The desktop panel and the phone show the same **Auto capture** switch. Use
either one. If both change at about the same time, the later change wins. If a
slow connection leaves it unclear whether Auto capture paused before or after
you turned it on, it stays paused.

| What happens | Auto capture |
| --- | --- |
| You open a page or **Save**, then return to scanning | Resumes. It waits for a different sheet if the last one is still in view. |
| **Insert** or **Retake** | Waits. These always take one manual shot. |
| A short loss of connection | Resumes after reconnecting |
| **Undo** of a capture, or **Delete** | Pauses |
| The desktop declines a page | Pauses |
| A manual shot has no outline | Pauses |
| A shot fails, or opening a page or **Cancel** interrupts its transfer | Pauses |
| You close the scanner, finish with **Save** or switch to **This camera** | Switches off |
| You pair again | Starts switched off |

When it pauses by itself, the desktop shows why, for example **Auto capture
paused · No outline found**. Turn the switch back on when you are ready. After
**Undo** or **Delete** of the last received page, or after a declined page, this
captures the sheet in view again.

#### Connection and pairing time

While scanning, keep the phone tab in the foreground and the desktop tab visible
and unminimised, as browsers suspend background tabs. Interruptions don't end
pairing, and a page that was on its way arrives once both are back. While
reconnecting, Insert and Retake wait for the phone. If transfers keep failing on
a slow connection, choose **Unpair**, pair again and lower the resolution in the
phone's **Camera settings**.
If Castle reports that Tailscale is starting, wait and retry **New QR code**.

The code and the approval have to happen within two minutes, as the desktop
shows, and without losing contact for 30 seconds. After that, the phone stays
paired with no time limit:

| What happens | Pairing |
| --- | --- |
| You close the scanner, also by discarding pages | Stays |
| You finish the last document with **Save** | Stays |
| You switch to **This camera** | Stays |
| The phone locks, or either device sleeps or loses contact | Stays, and reconnects by itself |
| You choose **Unpair** on either device | Ends |
| You reload or leave either page, or the browser discards the tab | Ends |
| The desktop is signed out, or Castle restarts | Ends |
| You close the scanner or switch to **This camera** before approval | Ends |

While the scanner is closed:

- **Scan** in the header shows a phone symbol, and screen readers say **phone
  paired**. This can lag up to half a minute behind an **Unpair** on the phone.
  If **Unpair** can't reach Castle, that page keeps trying while it stays open.
- The phone turns its camera off and may lock. Leave its scanner tab open.
- The next scan opens on the source you used last. **Use phone** connects without
  a new code. If the phone is asleep, unlock it and open its scanner tab.
  The camera returns by itself, unless the browser asks for permission again.
- The next scan starts empty, and **Auto capture** is off.

Castle keeps up to four pairings. A fifth replaces the one that was used longest
ago among those with a closed scanner or without contact. If all four are
scanning, or still waiting for approval, close or unpair one first.

If pairing ends during a scan, your pages, documents and a requested split stay on
the desktop. To go on, choose **New QR code**, pair again and check the
thumbnails before repeating a shot.
Received pages stay in desktop review until saved or discarded.

The live preview and detection stay on the phone. Each shot sends only
the original JPEG and detected outline, encrypted in the browser with a
key in the QR fragment. Desktop review requires ordinary colour JPEG
captures with no EXIF rotation or reflection. The phone uses HTTPS. Castle relays one encrypted
page at a time in memory, up to 16 MiB per page including framing. Lower
the camera resolution if needed. The relay drops it on receipt or cancellation,
when pairing ends, or once the desktop has been silent for 30 seconds. The phone
then keeps its encrypted copy and sends it again. Pairing uses no external QR
or image processing service.

### Reviewing a scan

Select a thumbnail to stop the camera and edit that page. **Back**
returns to the selected source. Castle remembers the device, resolution
request, mirror and timer settings for this scan. Turn the torch back on
if needed. With **This camera**, also turn **Auto capture** back on. With a
phone, it [resumes by itself](#auto-capture-with-a-phone). The strip shows the
original captures.
Escape cancels a crop or one-shot capture, then returns from the editor
to the source. At the source, Escape asks before discarding unsaved work.
**Close scan** goes directly to that prompt.

- Drag the selected thumbnail to move a page. Hold it near an edge to
  scroll. With a thumbnail focused, press Alt and Left or Right arrow.
  **Pages** also has move buttons.
- A page moved into another [document](#several-documents-in-one-scan) joins it.
  Drop it on the near or far half of a thumbnail there to place it before or
  after that page. With the arrow keys and buttons, a page at the edge of its
  document first joins the neighbour, then moves on past its pages.
- In **Pages**, choose **Insert before**, **Insert after** or **Retake**.
  Take one shot with this camera to return to review. **Cancel** keeps
  the scan unchanged. **Retake** replaces the selected capture and its
  edits in place. At 100 pages you can still retake a page. Delete a
  page to make room for an insertion. **Delete** removes the selected page.
- Use the zoom buttons to enlarge the preview up to eight times its
  fitted size. Scroll, swipe or focus the enlarged image and use arrow
  keys to pan. Press the zoom level to fit the page again.
  **Show original** and **Show edits** compare the capture and preview
  without changing the preset.
- **Undo** (Ctrl+Z or Command+Z) reverses the most recent action across
  the scan, including captures, splits and merges. You can undo directly
  from the camera, which also pauses auto capture. While the phone is taking or
  sending a page, also while it reconnects, wait for it to arrive first. Opening
  any page cancels the transfer. Undoing an appended shot keeps the
  editor open if the selected page remains. Up to 40 actions stay in memory.
  Deleted and replaced frames in undo history count toward the 128 MiB
  limit. New shots can shorten history, including losing the option to
  undo a retake near the limit.

### Correcting a page

Processing uses the full camera image and stays in memory in this tab. Each edit
starts from the same original, so changing presets keeps earlier edits.
While **Processing…** is visible, Castle shows the capture thumbnail
until the first edit is ready, then the last completed preview.
Brightness and contrast changes appear immediately as an approximation. Wait for
processing to finish to judge the final result, especially in Black & white.
New shots use the last preset you chose in **Preset**.

| Preset | Result |
| --- | --- |
| Original | Untouched capture, temporarily ignoring every edit |
| Colour | Light colour and lighting correction |
| Document (default) | Evens out shadows, balances paper colour and sharpens print while keeping coloured ink |
| Grayscale | Document enhancement in shades of grey |
| Black & white | Local thresholds for dark text against uneven paper |

- **Crop** starts with the detected outline, or the full frame if no
  outline was found. Drag the handles to the page corners on the
  original. A magnifier shows the selected corner while you drag or
  use the keyboard. Arrow keys move it one pixel on screen. Hold Shift
  to move ten. **Apply crop** straightens the page and corrects
  perspective. **Full frame** restores the outer corners.
- **Auto rotate** estimates which way is up from lines of print.
  Turn it off to keep the current orientation through further edits.
  **Deskew** corrects small tilts up to about 10°. Check the result,
  especially for graphics, tables, sparse pages or scripts other than
  mixed-case Latin text. **Rotate clockwise** turns the page a quarter
  turn and switches off **Auto rotate**.
- Use **Adjust** to change brightness and contrast. **Apply to all**
  copies these settings and the preset to every page of the scan, in all
  documents, preserving each page’s crop, rotation and deskew settings.
- **Reset** restores Document, the detected outline (or full frame),
  automatic corrections and neutral brightness and contrast. Reset
  affects only the current page and keeps your preference for new shots.
- If highlights have lost detail, try **Colour** or **Original**.
  If processing fails, try **Original** or capture at a lower resolution.

### Saving a scan

Wait for the last thumbnail, then choose **Save** beside the strip. The
camera stops. While the phone is connected, Save waits for a requested
shot, the timer and the page transfer to finish. If a transfer keeps
retrying, choose **Unpair** to abandon it and save the pages already
in the strip. If the phone loses contact, you can still save. Opening
the save screen pauses the phone and cancels any undelivered shot.
The tab assembles an image PDF in thumbnail order and shows the final
size. **Back** or Escape returns to your pages without saving. The phone
[stays paired](#connection-and-pairing-time) during text recognition and upload,
and after you finish with **Save** on this screen.

#### Check the pages while saving

The save screen shows the pages as they will be in the PDF, for a single scan
and for each document of a batch.

| Window | Where the pages are |
| --- | --- |
| Wide | Beside the form, in one scroll. Choose **Fit page** to see whole pages or **Fit width** for small print. |
| Narrow, or a phone | A row of thumbnails above the form. Choose one to open the pages full screen there. **Done** or Escape returns to the form as you left it. |

- Each page appears as soon as it is prepared, before any text recognition.
- **Paper size** and **Quality** show in the pages, including the margins of
  fixed sizes and paper turned for landscape images.
- With the keyboard, press Shift+Tab from the form to reach the pages, then
  scroll with the arrow keys, Page Up and Page Down.
- You can keep reading while a save runs and after one fails. The next document
  starts at its first page, in the same fit.
- The pages stay in this tab's memory. Castle doesn't cache them on disk.

#### Save several documents

With [several documents](#several-documents-in-one-scan), this screen comes up
once for each, titled **Document 1 of 3** and so on:

- **Save and continue** saves the document on screen, takes its pages out of
  the scan and shows the next. The last one offers **Save** and
  **Save and scan next**.
- Each document gets a fresh name. The other choices carry over, including
  tags. Change them for any document. Castle prepares the PDF and recognizes
  text only for the document on screen.
- **Back** returns to the documents you haven't saved. You can rearrange them or
  scan more pages. Saving a document clears the undo history.
- If an upload fails, **Retry** affects only that document. The ones before
  it stay saved.
- Closing the scan asks before discarding unsaved documents and says how many
  were already saved.

#### Fill in the form

- Edit the timestamped name. Castle adds `.pdf` if needed. The suggested
  folder is `/Scans`. Device, folder, tags and OCR work as in
  [Add files](#adding-files). Press Enter after each tag.
- For a name like `2026-12-15 Electricity invoice.pdf`, choose **Suggest name**,
  check the languages and choose **Read header on Castle**. The browser
  sends only the top 40% of the document's first PDF page to the computer
  running Castle. Tesseract reads it in memory. Castle keeps no draft.
  The naming languages carry over within this batch, independently of
  the languages for searchable PDFs.
- Check the heading and date before choosing **Use suggested name**.
  You can edit the name or save immediately, even while naming runs.
  Castle looks for a heading and a single date with a four-digit year.
  It reads numeric dates and recognizes month names in English, German,
  French, Italian and Spanish when you select those languages.
  Date ranges, uncertain results and OCR failures leave the timestamp or
  your own name in place. Go Back to edit the pages and request a fresh
  suggestion. An accepted name stays editable.
- **Auto** preserves each page’s proportions with an A4 long edge.
  **A4**, **Letter** and **Legal** fit the whole page, turning the paper
  for landscape images. **Quality** sets JPEG compression. Try **High**
  for fine print or **Compact** for smaller files. The images in a PDF
  can total up to 128 MiB. Changing paper reuses the prepared images.
  Changing quality encodes them again.
- **Save as searchable PDF** starts off. Tick it to embed selectable text
  before saving. **PDF languages** accepts up to eight installed languages
  and defaults to [`ocr.languages`](config.md). Check the read-only **Recognized text**
  page by page. Castle lists pages with no text and keeps their images.
- Changing pages, paper, quality or languages discards the preview and
  starts recognition again. **Cancel OCR** stops recognition. Choose **Retry OCR**
  to try again or untick the box to save the image PDF.
- Both save buttons wait for the searchable PDF while the box is ticked.
  Check the final size, including the text layer. The PDF can be up to
  132 MiB. Castle uploads the exact PDF used for the preview and indexes
  its embedded text immediately. **OCR new scans** has no effect on it.
- **Save** uploads just the PDF by default. **Keep original captures**
  also saves the full-resolution images in page order. For `Report.pdf`,
  look in `Report/001.jpg`, `Report/002.jpg` and so on. Extensions follow
  the browser format. These are unedited camera images, including anything
  outside your crop. The browser may compress them. Sensor RAW is not
  guaranteed. Tags apply to all the files. Removing the PDF leaves the
  originals in the store and vice versa.
- For an image-only PDF, **OCR new scans** queues [OCR](#ocr) after ingest.
  This makes new scans searchable in Castle. For selectable text in a
  separate download, [export a searchable copy](#searchable-pdf-export).
- **Save and scan next** starts another document with a fresh name,
  empty strip and no undo history. It returns to the same camera, or the
  paired phone. The phone counts transfers across
  documents. If **Auto capture** was on, it resumes by itself with the next
  sheet. It doesn't take the last sheet the desktop accepted again. Remove
  or replace it for the next capture. If the panel says **Auto capture
  paused**, for example because a transfer was interrupted, turn it back on.
  The camera settings, preferred preset, filing details, paper, quality,
  searchable PDF choice and languages, background OCR setting and choice
  to keep originals carry over within this batch.
  The option to restore removed content resets
  after each document and when you go **Back** to review.

#### If saving stops

Keep this tab open. The PDF goes first. Originals only
start uploading once Castle confirms the PDF. **Cancel upload** stops
further uploads. Anything already saved stays in the store, even if the
reply was lost. If the upload reports that you’re signed out, sign in
again in another tab. The scan stays open meanwhile. **Retry** sends the
files again.

Once the PDF is confirmed, Retry keeps its exact bytes, name, device and
folder. Paper, quality and searchable PDF settings lock. Retry skips
recognition. Turn off **Keep original captures** to finish without the
remaining originals. To change the PDF or destination, go **Back** and start a separate save.

Castle accepts identical content at the same path and refuses to replace
different content. Choose another name or folder for a collision.
To restore content you removed, select **Ingest previously removed
content** and retry. If you removed only the PDF, its old originals
folder can still occupy the name.

### Scan privacy

- Castle processes the live video in the camera tab. It sends no frames
  to third-party services. A paired shot transfers the **whole original**
  to desktop review, including the area outside the detected page.
- Opening **Save** prepares the PDF locally. **Read header on Castle**
  sends the header before saving, even if you later cancel. With the
  **Original** preset this includes the top of the uncropped frame.
  The host processes that request in memory and discards the result.
- **Save as searchable PDF** sends the **whole assembled PDF** to the
  computer running Castle before you save, even if you later cancel.
  While ticked, this happens again when you change the document or
  recognition settings and when **Save** moves on to the next document or scan.
  Castle processes it in memory, returns the PDF and text to this tab,
  and keeps neither on the server.
- Only the final save actions file the PDF and any requested originals.
  Completed indexing OCR stays in the store. A searchable download
  stays wherever your browser saves it. Discarding a scan clears the
  review and undo history. It cannot recall uploads or downloads.

### Troubleshooting a scan

| Symptom | What to try |
| --- | --- |
| Camera access denied or no permission prompt | Open Castle on localhost on the host or over HTTPS on the phone. Allow the site in the browser and the browser in system camera settings, then choose **Retry**. |
| Auto capture stalls or skips a similar page | Use a dark, plain background and even light. Move glare off the print, uncover the corners and check the last thumbnail before using **Capture**. |
| Space or N does nothing, or presses a button | Click an empty spot in the phone panel, or the preview of **This camera**. Wait for **Phone connected** before the first page, and for the rising notes or **Received capture** before each next one. Castle ignores Space before that. N needs at least one page in the scan. |
| **Auto capture** switched itself off | The panel [says why](#auto-capture-with-a-phone). Fix that, then turn it back on. |
| **Phone not responding** | Unlock the phone and open its scanner tab. It reconnects by itself. If it locks while you scan, check its [screen lock settings](#watch-the-paper-not-the-phone). |
| The phone asks for a new QR code, or **Pairing ended** | The phone's tab was reloaded or discarded, or someone [ended pairing](#connection-and-pairing-time). On the desktop, choose **Unpair** if it still shows the phone as paired, then **New QR code**. Your pages stay. |
| **All four scan slots are in use** | Close the scanner in another tab, or choose **Unpair** there, then **New QR code**. |
| **Signed out** while scanning | Sign in again in another tab of the same browser. Back in the scan, choose **New QR code**. |
| Phone says it sent more pages than the desktop shows | The phone counts transfers across saves, including retakes. Check the desktop strip for replacements or deletions. |
| Page processing fails | Go **Back** and check the full frame for private details. For JPEG captures, choose **Original** on the affected pages and **High** quality when saving. Castle can then use those JPEGs directly. This skips all edits, including cropping. |
| PDF images exceed the size limit | Try **Compact** to compress the images again. This requires working image processing. |
| The tab runs low on memory | Save while the tab is still open. Save documents as you go and use a lower camera resolution for future shots. A browser can close the tab before Castle reaches its limits. Unsaved pages cannot be recovered. |
| Upload stopped | Keep the save screen open and [retry the same save](#if-saving-stops). Check for a saved PDF before starting over. |
| No suggestion or wrong heading | Check the first page, orientation and languages. Small print can make a body line look like the title. Enter a name manually. |
| The saved filename is missing from results | Clear search filters and check the destination in [Folders](#folders). Identical PDFs saved under different names share one search result. |
| Searchable PDF unavailable | Check **About**, Tesseract language data and PDF support (`pdf.ttf`). If a preview or export is running, wait for it to finish and choose **Retry OCR**. |
| No text or incorrect words | Check languages, orientation, focus and contrast. Retake unclear pages. If all pages are blank, untick **Save as searchable PDF** to save the images. |
| Searchable PDF too large | Lower the quality or save fewer pages. [Split the document](#several-documents-in-one-scan) if the preview exceeds the 1 MiB indexing limit. |
| Search misses words in a saved PDF | Check the embedded text with **Download**. For image PDFs, check the OCR queue or choose **OCR** in details if available. Naming and searchable export leave the index unchanged. |
| Newly installed OCR tools or languages are missing | Finish saving any open scan and let running jobs finish. Restart `castle serve` or run `castle service restart`, then reopen the web UI. Check **About** for the tools and **OCR** for the languages. |

## Adding files

Click **Add files** in the header, or drop files or folders anywhere on the
page. The dialog takes any number of drops, plus *Choose files…* and *Choose
folder…*, then shows the file count and size before anything is sent.

| Field | Meaning |
|-------|---------|
| *Device* | Logged as the files' device, as `ingest --device` (default `web`, remembered in this browser) |
| *Folder* | Optional absolute path put before every logged path, e.g. `/Users/sam` |
| *Tags* | Optional tags for every file added, as `ingest --tag`; each typed and confirmed with Enter, existing tags suggested; not remembered |
| *OCR new scans* | Queues new PDFs without text as [OCR](#ocr) jobs; starts ticked with `ocr.on_ingest` |
| *Ingest previously removed content* | As `ingest --allow-removed`; off by default and not remembered |

What gets logged:

- Browsers give no real paths, only paths relative to what was picked or
  dropped. A dropped `Trip` folder's files are logged as `/Trip/Day1/a.jpg`,
  single files as `/a.jpg`, under *Folder* if given. The [Folders](#folders)
  view shows them under the device.
- The modification time is the browser's (millisecond precision). Some phone
  photo pickers report the time of picking instead.
- The same name sent again to the same device and path, with other content
  (two phones' `IMG_0001.jpg`), becomes a newer version of that path, as with
  `castle ingest`. Pick different device names to keep them apart.

Tags:

- Given to the content of every file the run logs: new, already in the
  store, and unchanged (not sent, but tagged all the same). Not to files
  removed before, skipped by name or failed; an interrupted file is tagged
  once it is sent again and stored.
- Each file's content is tagged once, in the store's spelling
  of a tag it already has (`FAMILY` is written `Family` if the store has
  that). Tags that differ only in case or spacing are one.
- Logged in the device's log, right after each file's ingest record, in the
  same sync. Unchanged files' content is tagged by a request of its own.
- Bad tags (empty, with a comma, over 100 characters) are refused before
  anything is sent. **Retry failed** uses the same tags; after **Cancel**,
  tags given by finished requests stay. There is no Undo: remove tags with
  [*Remove tags*](#changing-many-files-at-once).

How it runs:

- Skips what `castle ingest` skips: `.DS_Store`, Syncthing folders and temp
  files (in the browser, and again on the server).
- Before sending, asks which files are unchanged (same device, path, size and
  time as an earlier ingest, content still stored) and skips them. Sending a
  folder again sends only what is new.
- Sends up to 3 requests at once. Small files go up to 50 (32 MiB) per
  request, files from 8 MiB one per request. The server receives 3 at a
  time; more, from other browsers, wait their turn. No size limit: files
  stream to disk. If the selection is larger than the store's free disk space, the
  dialog warns.
- Each request answers once its files are logged and synced, so "new" means
  stored for good, as a successful `castle ingest` does.
- Progress shows files and bytes sent and a tally: new, already in the store,
  unchanged, removed before, skipped by name, failed; and with tags, how
  many files were tagged and how many already had them (*Tagged 120 files
  with “Lisbon trip”*). The dialog can be
  closed; the upload goes on, the header button shows its percentage, and a
  banner on the search page shows how it's going (**Show** reopens it).
  Leaving the page asks first, since it stops the upload.
- **Cancel** stops sending. Files already added stay in the store.
- A file that fails (unreadable, connection lost) is listed with its reason,
  and the others carry on. **Retry failed** sends the failed ones again.
  Errors every file would hit (a full disk) stop the run: the files of the
  request that failed are listed as not confirmed (some may be stored, and
  sending them again is safe), the rest as not sent.
- Content [deleted](#deleting-files) or removed by `castle remove` while it
  is being sent counts as removed: it is skipped, unless *Ingest previously
  removed content* is ticked. Deleting never touches uploads still being
  received.
- While another Castle command holds the store, uploads wait and retry by
  themselves: after 3 seconds, then twice as long each time, up to a minute.
  The server learns the store is busy only after receiving a request's
  files, so each retry sends them again.
- When done, search results and open folders refresh.
- Works the same over [Tailscale](#over-tailscale) for signed-in devices, so a
  phone can add its photos.

How uploads reach the store (see [Store](store.md#adding-files-from-the-web-ui)):

- Each file streams into the store's `tmp/` and is made read-only, synced,
  hashed and analysed there, without the store lock. Searches, tags, OCR and
  other uploads go on meanwhile.
- The exclusive lock is then taken briefly to link each file into `blobs/`,
  log it (one sync per request) and index it. The order of writes is the
  same as `castle ingest`'s.
- A `castle ingest` or `replicate` that starts meanwhile empties `tmp/`. The
  files it deleted are sent again (up to 3 tries in all).
- Nothing is written outside the store. The browser keeps nothing it sent.

## Theme

The header switcher picks Light, Dark, or System (follows OS theme changes
live). Arrow keys move between them.

| Priority | Source |
|----------|--------|
| 1 | Choice made in this browser (once set, including System) |
| 2 | `serve.theme` in the [config file](config.md) |
| 3 | Operating system preference |

- Saved in browser `localStorage` (`castle-theme`) per browser and origin
  (`127.0.0.1:8001` and `localhost:8001` differ), beside view mode, sort order,
  thumbnails and timeline toggles, and details-panel width. Theme applies
  across open tabs immediately; the others apply on load.
- These are UI preferences, not derived from store content, so keeping them is
  no exception to `remove` leaving no copies behind.
- Applied before first paint so dark mode never flashes light on load.

## About

*About* in the header shows what [`castle info`](commands.md#info) prints:

- the version (and git commit), with a link to the releases to compare it with;
- each optional tool: found or missing, its path (from `[tools]` or `PATH`),
  the package that provides it, and what is lost without it; a warning mark
  on the button says one is missing;
- the store, index and config file paths, and the service's log.

It looks again each time it opens, at what is on disk now. `castle serve`
itself reads the config file and finds tools when it starts: after installing
a tool or changing the config, restart it. castle never checks for a newer
version itself.

## Timeline

Bars above the results count matching files by year, month or day across
all pages. They use the same *Date* as the list, including corrections.
For photos and videos this is when they were taken. For documents and audio
it is the [document date](metadata.md#documents) or
[release date](metadata.md#audio). A date can also come from the file name.
On the map, only files with a location count.

- The *Timeline* switch in the results toolbar shows or hides it (shown by
  default; the choice is [kept in this browser](#theme)). Hidden, it is not
  loaded at all.
- The scale follows the date range searched and the matches' own dates,
  whichever is narrower: years by default, months for 3 years or less, days
  for 2 months or less. So a search narrow for another reason (text, a tag, a
  folder, the map) is not drawn as one bar.
- The matches' span is that of those dated to a day; matches all on one day
  show as months of that year. Matches dated only to a month or a year (a
  correction) do not change it; when no match has a day, those dated to a
  month pick between months and years.
- The axis shows the matches in context: months from January of the first
  year to December of the last, days of whole months, cut to the date range
  searched. A date range narrower than that is shown whole.
- Click a bar or drag across several to set *Date from* and *Date before*
  (as `find --after`/`--before`). Click *Show 2019* or *All time* to widen.
- Keyboard: `Tab` to focus bars, `←`/`→` (`Home`/`End`) to pick one,
  `Shift+←`/`→` for a range, `Enter`/`Space` to apply, `Esc` to clear, `-` to
  widen.
- Dates bucket by their local digits regardless of UTC offset
  (`2019-12-31T23:30-05:00` counts in 2019).
- Files without a date, or with coarser precision than the active scale
  (e.g. a year-only correction in a month's days), are counted separately.
- Computed in SQLite per request; only aggregate counts reach the browser.

## Map

- Plots up to 10,000 located matches as points, grouped into numbered clusters
  where crowded.
- Click a point to open the file, or a cluster to zoom in. Clusters that zooming
  cannot split (files taken at one spot) list their files below the map.
- Drag to pan. Zoom with `Ctrl`+scroll (`⌘`+scroll on macOS), trackpad pinch,
  `+`/`-` buttons, or arrow and `+`/`-` keys. Plain scroll scrolls the page. (On
  touch screens, only buttons and keys zoom.)
- **Search a box:** drag a rectangle to filter by *Within*
  (`south,west,north,east` in degrees; `west > east` crosses 180°).
- **Search a circle:** drag outward from a center point to set *Near* and
  *Radius*.
- A new area (or *Find nearby* in a file's details) replaces the previous area
  while keeping other filters.
- Fully offline: Natural Earth country outlines are built into Castle and drawn
  in the browser, with no tiles, CDNs, or external geocoding.
- Only the *Map* link in a file's details opens OpenStreetMap, and only when
  clicked.

## Folders

Shows ingested source paths as a folder tree per device, matching each machine's
original hierarchy.

- Top-level entries are devices (`ingest --device`). Single-child folder chains
  collapse into one row (`/home/sam/Pictures`).
- Folders load lazily when opened, showing recursive file counts and total size.
  Files load alphabetically, 500 at a time (*Show 500 more*).
- Each file shows its current content (last ingested at that path): its
  *Date* (as in the list), *Added*, *Modified* (the source file's mtime), type
  and size. Paths that had other contents show *N versions*, expandable newest
  first with the same columns: each version has its own *Date*.
- Content ingested from several paths appears at each path.
- [Removed](commands.md#remove) content disappears from the tree, making any
  prior version current (or dropping the path if none remain).
- After tags, corrections, or OCR finish, open folders and version lists refresh
  in place.
- Active search filters test each path's current content, hiding empty folders;
  *Path contains* (or *Path matches*) tests each path directly.
- Each folder has a *Show only this folder* filter button (sets *Path contains*
  to `<path>/`, turning *Glob* off) and a *Download as zip* button
  ([below](#download-as-zip)).
- The [timeline](#timeline) counts unique content hashes, so its counts can
  differ from folder path counts when duplicates exist across paths.
- Non-UTF-8 bytes display as `\xNN`, while Castle still distinguishes them from
  literal `\xNN` characters.
- Devices, folders, files, and earlier versions can be ticked for
  [bulk actions](#changing-many-files-at-once) ([below](#selecting-folders)).

### Selecting folders

Ticking a device or folder selects every file under it, at any depth: each
path's current content, of the paths the active filters match (what the
folder's count says). Earlier versions are not included; tick an *Earlier
version* row to select one (counted while its file is shown, i.e. its current
content matches the filters).

- Unticking a folder or file inside a ticked folder leaves it out; ticking
  something inside that again puts it back. The nearest tick above a path
  decides.
- A folder with something below it that differs (left out, or ticked inside an
  unticked folder) shows a dash. Clicking it selects all of it.
- Unticking a folder also drops earlier versions ticked below it.
- The selection bar counts different files, since actions change content: the
  same photo at 3 paths is 1 file. When paths differ, it says how many:
  *1,234 files selected (1,240 paths)*.
- The server works out the files when an action is clicked (each action sends
  exactly those files, as from List). At most 10,000 at once: above that, the
  actions stay disabled. While the selection is counted again (files changed),
  they wait for the count.
- Content is *also elsewhere* when it has a path outside the selection (another
  folder, another device, or an earlier version elsewhere). Tags and
  corrections belong to the content, so they change it there too; each dialog
  says how many: *2 files · 1 also elsewhere*. OCR counts only the files it
  will read: *21 files · 1 to OCR also elsewhere*.
- [Deleting](#deleting-files) also lists what was ticked, warns about files also
  elsewhere with up to 10 of their other paths, and offers *Keep files also
  elsewhere* to delete only files found nowhere else.
- A new search, leaving Folders view, or deleting files (from the selection
  bar or a file's details) clears the selection. Tags, corrections, and OCR
  finishing keep it, counted again.
- Each count drops ticks that no longer select or leave out anything: a file
  an edit took out of the search, a folder whose files are gone, an earlier
  version whose file is no longer shown. What is selected stays the same; *Undo*
  of a tag change brings a file back unticked.
- It is separate from the List and Grid selection.

### Download as zip

- Shows a dialog with archive name, file count, and total size before starting.
  *Include earlier versions* adds older contents as `notes-v1.txt`,
  `notes-v2.txt`, etc. (oldest first; current content keeps its name).
- Applies active search filters (matching paths bring all versions when
  *Include earlier versions* is checked).
- Names, times, and compression match [`export --folder`](commands.md#--folder)
  zips. The dialog reports skipped paths with `.` or `..` parts and files
  recorded as `/` that have no filename to recreate.
- Streams the zip directly to the response without writing temp files on disk.
  The browser gets no total size and cannot resume an interrupted download.
- Closing the tab or canceling the download stops server work. Stopping `serve`
  gives active downloads 2 seconds before cutting them off.
- Holds the store lock only while listing files, not while streaming. Concurrent
  ingests are safe; a file [removed](commands.md#remove) mid-stream fails the
  download rather than omitting it silently.
- Works the same over [Tailscale](#over-tailscale) for signed-in devices.

## OCR

Extracts searchable text from scanned PDFs and photos of documents, as
[`castle ocr`](commands.md#ocr) does.

- **Single file:** click *OCR* in the details panel (shown for PDFs without a
  text layer and supported photos never OCRed).
- **Bulk selection:** click *OCR* in the selection bar. Photos require ticking
  *Include photos*; PDFs with text, already-OCRed files, and unsupported types
  are skipped and reported.
- **Languages:** defaults to `ocr.languages` and accepts only languages
  installed in Tesseract (`tesseract --list-langs`).
- **Background queue:** requests return immediately and run `ocr.jobs` at a time
  (default 1; see [Config file](config.md)). At most 500 jobs wait in the queue.
- **Status banner:** tracks waiting, running, done, failed, and canceled jobs,
  with per-job cancel and *Cancel waiting*. Stopping `serve` cancels all jobs;
  nothing is kept for unfinished jobs.
- Completed jobs refresh the search results and the file's details panel.
- Castle saves OCR text at most once per file (see
  [OCR only once](metadata.md#ocr-only-once)).
- Jobs run without the store lock so other commands can write, then take the
  exclusive lock (waiting up to 10 minutes) to save each result, discarding it
  if the file was removed meanwhile.

### Searchable PDF export

For a [scan saved as a searchable PDF](#saving-a-scan), use **Download**
directly. Its text is already embedded.

For an image PDF, open its details, choose **Export searchable PDF**, check the
languages and select **Download copy**. Keep the dialog open while Castle
reads the pages. Long scans can take several minutes. Closing the dialog
cancels the export. **Download** still gives you the exact original.

- Available for image PDFs with or without saved OCR. Castle keeps plain text
  without word positions, so it runs OCR for each export. The downloaded
  `-searchable.pdf` adds invisible, selectable text over the scan. Check
  copied text against the image, especially columns or sideways print.
- Castle prepares one searchable PDF at a time in memory. Exports and
  scan previews share this limit.
  It sends the original bytes followed by the text layer. The browser holds
  the complete download and keeps its URL for 40 seconds to allow slow starts.
  The stored PDF, saved OCR and search index stay unchanged. Deleting a scan
  won’t delete downloaded copies.
- Requires [Poppler and Tesseract](install.md) with language data and PDF
  support (`pdf.ttf`). Supports unencrypted scans up to 100 pages and 132 MiB.
  Allow memory on the server for the PDF, its parsed structure, the text
  layers and one page of OCR work at a time.
- Pages with no recognized words stay in the copy and are listed in a warning.
  If no page yields text or a tool fails, no copy downloads. Check the
  languages and page orientation or retry after fixing the reported error.

## Changing many files at once

Bulk actions work in List, Grid, Map clusters, [Folders](#selecting-folders)
and [Similar photos](#duplicates). The selection bar stays at the top of the
results as you scroll, except on small screens or when the bar would take up
more than a quarter of the results area. After an action, the results scroll
back to show the report and **Undo** when available.

| Selection | List | Grid | Folders |
|-----------|------|------|---------|
| Single file | Checkbox | Checkbox, or `Ctrl`/`⌘`/`Shift`-click | Checkbox (also an earlier version) |
| Range | `Shift`-click checkbox | `Shift`-click checkbox or tile | - |
| All visible | Header checkbox | *Select all* | - |
| Folder or device | - | - | Checkbox: every file under it |

- In *Similar photos*, use the Grid controls for single files and ranges.
  A range stays within one group. The bar shows the selected count and size.
  Changing pages, threshold or comparison mode clears the selection and
  closes unsubmitted bulk dialogs.
  Refresh keeps only photos still shown.
- Actions: **Add tags**, **Remove tags**, **Correct** (date, location, or
  undo corrections), **[OCR](#ocr)**, and **[Delete](#deleting-files)**.
- A new search clears the selection; only visible files stay selected (in
  Folders, [files under ticked folders](#selecting-folders) count too).
- Tags and corrections run as one request under one store lock with one log
  sync. OCR queues one request, writing each file's result as its job finishes.
- Reports how many files changed, already matched, or could not be found (e.g.
  removed meanwhile).
- Tag changes offer **Undo**, reverting only the files that changed (one request
  per tag; retryable if partially failed).
- Multi-file corrections and tag changes to 50+ files ask for confirmation. OCR
  does not, since it only adds text to un-OCRed files. Deleting always asks,
  with the number of files typed (for one file, the start of its name).
- Limits: up to 10,000 files and 100 tags per change.

## Deleting files

Removes files from the store for good, as [`castle remove`](commands.md#remove)
does ([what that means](store.md#remove)).

- **Single file:** *Delete from the store* at the bottom of the details panel
  (in any view, including Folders and Duplicates).
- **Bulk selection:** *Delete* in the selection bar (up to 10,000 files),
  including [folders ticked](#selecting-folders) in Folders view.
- The dialog names the file and every path it was ingested from (or the first
  10 files and their total size), and warns that deleting cannot be undone,
  forgets tags, corrections, and source paths on every device, blocks
  re-ingesting unless `ingest --allow-removed`, and reaches replicas on the
  next `replicate` but not earlier backups.
- In *Similar photos*, the dialog warns how many groups would lose every
  photo. Omitted photos still count as remaining. Deleting from the bar or
  details refreshes the groups and returns to the last page if necessary.
  Bulk deletion waits for refresh to finish. If a failed request may have
  deleted some photos, review the refreshed groups before trying again.
- From Folders view, it also lists the devices, folders and files ticked (up
  to 10) and how many were left out under them. Files also ingested from paths
  outside the selection get a warning with up to 10 of those paths, since
  deleting removes them there too. *Keep files also elsewhere* leaves those
  files out, and the number to type changes with it.

| Deleting | Type to confirm |
|----------|-----------------|
| One file | The first 4 characters of its name as the details panel shows it (the whole name if shorter) |
| Several files | The number of files |

- The name is matched exactly, case and spaces included (only a number of
  files may have spaces around it). Characters count as a reader
  sees them (an emoji or accented letter is one), and non-UTF-8 bytes are typed
  as shown (`\xff`). Content with several paths uses the name in the details
  header, which may differ from the name a list row shows.
- The server checks the number too: a request whose confirmed count differs
  from its files removes nothing.
- Runs as one request under one store lock: tombstones logged with one sync,
  logs rewritten once. If the store is busy, nothing is deleted; try again.
- Files already removed meanwhile are skipped and reported; the rest are
  deleted. If deleting the blobs fails after the removal is logged, the error
  says so; `castle verify` lists what is left, and `castle remove` finishes it.
- Cancels OCR jobs of deleted files, closes their details, and refreshes
  results, timeline, and folders.
- Logged under the hostname of the machine running `serve`, like tags.
- Tailnet devices signed in may delete too ([Security](#security)).
- `serve.allow_remove = false` in the [config file](config.md) hides every
  delete button, and the server refuses deletions. Restart `serve` (or
  `castle service restart`) after changing it.

## Previews

| Type | Preview source | Requires |
|------|----------------|----------|
| JPEG, PNG, GIF, WebP, TIFF, BMP | Decoded photo | - |
| Camera RAW | Largest embedded JPEG | - |
| HEIC, AVIF | Decoded photo | `ffmpeg` 8.1+ |
| Videos | Frame at 1 s (or first frame) | `ffmpeg` |

- Standard photos and RAW files up to 256 MiB. HEIC, AVIF, and videos have no
  size limit because `ffmpeg` scales the frame down before piping to Castle.
- RAW: CR2, CR3, NEF, ARW, DNG, PEF, RAF, ORF, RW2, and other TIFF-based RAWs.
  Videos: MP4, MOV, 3GP, MKV, WebM, AVI, WMV, MPEG, FLV.
- Phone HEIC photos are tiled; `ffmpeg` 7.1 and 8.0 read only untiled HEIC and
  produce no preview rather than one tile. `ffprobe` locates tiles and skips
  iPhone HDR gain maps.
- Generated on demand in memory (at most 320 × 320 px; `ffmpeg` pipes frames
  directly to Castle), never written to disk. `ffmpeg` reads only the detected
  format with networking off.
- Formats a browser cannot render (HEIC, TIFF, RAW, unplayable videos) show
  their preview in the details panel.
- A photo's details list up to 12 similar photos within the default 8-bit pHash
  threshold, closest first (direct neighbors, not the full transitive
  `dups --similar` group).
- Responses tell the browser not to cache previews or files, so no copy outlives
  `castle remove`.

## In the background

```sh
castle service install     # start now and at every login
castle service open        # open the UI signed in
castle service status
castle service restart     # after an upgrade or config change
castle service sign-out    # sign every browser out
castle service uninstall
```

| | macOS | Linux |
|-|-------|-------|
| Runs as | launchd agent `com.castle.serve` | systemd user unit `castle-serve.service` |
| Unit file | `~/Library/LaunchAgents/com.castle.serve.plist` | `~/.config/systemd/user/castle-serve.service` (or systemd's `XDG_CONFIG_HOME`) |
| Logs | `~/Library/Logs/castle/serve.log` | `journalctl --user -u castle-serve.service` |

- Runs `castle serve` as your user and reads the [config file](config.md) on
  each start.
- `install` records `--store`, `--config` (or `CASTLE_STORE`/`CASTLE_CONFIG`),
  `PATH`, and active XDG directories in the unit (XDG variables not set at
  install time are not inherited from systemd's environment either). Re-run
  `install` to update them, or `install --print` to inspect the unit.
- `install` refuses a missing store or missing `[tools]` and keeps the invoked
  binary path including symlinks (`~/.nix-profile/bin/castle`). Run it from a
  permanent binary path, not a build directory.
- Listens strictly on `serve.port` (default 8001) and fails if that port is
  taken, logging the reason rather than picking another port. To use another
  port, see [Choosing the port](#choosing-the-port).
- Never opens a browser or prints a sign-in link. Writes the link to
  `$XDG_STATE_HOME/castle/serve-url` (else `~/.local/state/castle/serve-url`)
  with mode `0600` and removes it on stop. `castle service open` verifies the
  token and opens the link like [`castle open`](commands.md#export-open).
- Each restart (an upgrade, a crash, a reboot) changes the link, but browsers
  stay signed in: the link only buys a cookie, which holds a session secret kept
  in `~/.local/share/castle/serve-session` (`$XDG_DATA_HOME/castle/`, mode
  `0600`, outside the store) and lasts 400 days, also after quitting the
  browser. A secret file readable by others, or not yours, is replaced, which
  signs browsers out. A plain `castle serve` keeps no secret: its restarts sign
  browsers out.
- `castle service sign-out` writes a new session secret, signing every local
  browser out. The running service picks it up within a second, without a
  restart. `castle service open` signs a browser in again. Tailnet devices are
  not affected (see `--tailscale-reset`).
- `install` and `restart` wait up to 30 seconds for `ready`; if still starting
  (reindexing, waiting on an ingest, or failing), check `status` and the logs.
- Auto-restarts on failure: on macOS at most once a minute; on Linux after 10
  seconds, giving up after 5 failures in 5 minutes (e.g. an unmounted external
  drive). `restart` and `install` retry immediately.
- On stop, active OCR jobs stop as with `Ctrl-C` (45-second timeout before
  kill). `uninstall` keeps the unit file if stopping fails so it can be retried.
- With Home Manager (`programs.castle.service`, see
  [Home Manager](install.md#the-web-ui-in-the-background)), `install` and
  `uninstall` are refused while `open`, `status`, `restart`, and `sign-out`
  work.
- With `serve.tailscale = true` in config, the service serves the
  [tailnet](#over-tailscale) too and removes its route on stop. The service
  prints no startup QR code. In the UI, use **Connect a device** to sign
  a device in or [**Use phone**](#use-a-phone-as-the-desktop-camera) in
  **Scan** to pair a camera.

## Over Tailscale

`castle serve --tailscale` serves the UI to your other devices at
`https://<machine>.<tailnet>.ts.net:<port>` (the same port as on `127.0.0.1`).

1. Install [Tailscale](https://tailscale.com) on this machine and client
   devices, and enable [MagicDNS](https://tailscale.com/kb/1081/magicdns) and
   [HTTPS certificates](https://tailscale.com/kb/1153/enabling-https). Castle
   runs `tailscale` from `PATH` (or the macOS Tailscale app bundle).
2. Start `castle serve --tailscale`. Once up, it prints the HTTPS URL and (in a
   terminal) a QR code that signs one device in.
3. To add more devices, open **Connect a device** in the header of a signed-in
   session for a fresh QR code and short code (e.g. `ABCDE-FGHJK`).
4. On the new device, scan the QR code and tap **Sign in**, or open the URL and
   type the code.

| One-time code | Behavior |
|---------------|----------|
| Lifetime | Single-use, valid for 2 minutes (**New code** makes another) |
| Input | Ignores case, spaces, and dashes; `O`, `I`, `L` count as `0`, `1`, `1` |
| Link previews | Opening the QR URL does not consume the code; only **Sign in** does |
| Session | 400-day cookie, persists across `serve` restarts |

- `castle serve --tailscale-reset` writes a new login token to
  `~/.local/share/castle/tailnet-token` (`$XDG_DATA_HOME/castle/`, outside the
  store), then exits. A running `castle serve --tailscale` picks up the new
  token within a second, signing out every tailnet device without a restart.
- One token serves all stores on the machine: a device signed in on a port stays
  signed in if another store is served on that port.
- Signed-in tailnet devices have the same access as the local browser,
  including adding files and making codes for other devices.
- Set `--port` or `serve.port` to keep a stable tailnet URL if port 8001 might
  be taken.

How `--tailscale` manages `tailscale serve`:

- Forwards HTTPS on `<machine>.<tailnet>.ts.net:<port>` to a second Castle
  listener on `127.0.0.1` (Tailscale terminates TLS).
- Never replaces or shares another route on that port (another path there would
  share the origin and cookie), and refuses ports opened to the public internet
  via Funnel (removing its route if Funnel is enabled later). Local serving
  continues with a warning.
- If Tailscale is stopped or drops the route, Castle keeps serving locally and
  retries every 10 seconds.
- Clean exit removes only Castle's route. Routes left by a killed process are
  recorded in `tailscale-routes/<port>` beside the token and replaced on the
  next start on that port. On another port, they stay until you
  [remove them](#remove-a-leftover-route).

### Remove a leftover route

If Castle was killed and now uses another port (the default was 8071 up to
0.16.0), its old route may still be there. Castle does not remove it, as the port
may serve something else by now. For port 8071:

1. Stop any Castle still running on the old port. A clean exit removes its route.
2. Show the target Castle recorded. If there is no such file, leave the route
   alone: nothing says it is Castle's.

   ```sh
   cat "${XDG_DATA_HOME:-$HOME/.local/share}/castle/tailscale-routes/8071"
   ```

3. Run `tailscale serve status` and find the `/` proxy under the HTTPS address
   ending in `:8071`. Go on only if its target is exactly the recorded one
   (`http://127.0.0.1:<port>`). If it differs, or you are not sure the route is
   Castle's, leave it alone.
4. Remove the route, then the record:

   ```sh
   tailscale serve --https=8071 --set-path=/ off
   rm "${XDG_DATA_HOME:-$HOME/.local/share}/castle/tailscale-routes/8071"
   ```

## Security

- The local listener answers only `localhost`, `127.0.0.1`, or `[::1]` hosts.
- Local API access requires the random per-run token in the startup link (or
  `serve-url` file), traded for an `HttpOnly`, `SameSite=Strict` cookie
  (`castle_session_<port>`). For a plain `serve` the cookie holds that token
  and ends with the browser session. Under `castle service` it holds the kept
  session secret instead, for 400 days: a leaked link stops working at the next
  restart, a signed-in browser does not. `castle service sign-out` ends every
  such session.
- The tailnet listener answers only the machine’s tailnet host and port.
  Store access requires signing in with a one-time code. Tailnet codes
  work only on that listener and the local startup link works only on the
  local listener. Castle distinguishes listeners by socket and ignores
  forwarded headers.
- [Phone pairing](#use-a-phone-as-the-desktop-camera) uses
  `/api/scan/phone` and `/api/scan/page` on the tailnet without a login
  cookie. The QR contains a single-use 256-bit invitation valid for two
  minutes. After desktop approval, the phone can send captures to that
  desktop tab only, and only while its scanner is open and set to **Use phone**.
  Its pairing secret grants no store access. The browsers
  share an AES-GCM key via the QR fragment and never send it to Castle.
  Castle holds one encrypted page per scan in memory (up to 16 MiB).
  It drops a page that the desktop hasn't fetched once the desktop has been
  silent for 30 seconds. Before approval, pairing ends if either device loses
  contact with Castle for 30 seconds. After it, pairing has
  [no time limit](#connection-and-pairing-time). The secrets and the key stay in
  the memory of Castle and the two pages, never in browser storage, so
  reloading a page or restarting Castle ends pairing. `/api/scan/close` ends one
  without a login cookie, so that a signed-out desktop can still unpair. It
  needs the desktop's 256-bit secret.
- One-time codes are 10 random characters (50 bits), work once and briefly, with
  at most 16 pending at once. The cookie (`__Host-castle_tailnet_<port>`) is
  `HttpOnly`, `Secure`, and `SameSite=Strict`; its `__Host-` prefix keeps other
  paths and plain-HTTP services on the host from shadowing it.
- Browsers send cookies across all ports of a host, so other HTTPS services on
  the machine's tailnet name receive the tailnet cookie too. Only the machine
  owner can add `tailscale serve` routes; run `--tailscale-reset` after removing
  any untrusted one.
- On `Ctrl-C` or `SIGTERM`, Castle removes its Tailscale route before closing
  the listener so the route never points at a released port. A second signal
  exits immediately, leaving the route recorded to replace on the next
  start on that port.
- All mutating requests (adding files, tags, corrections, starting or
  canceling OCR, deleting files) must come from the UI's own page.
- Uploads must be sent as `application/octet-stream`, which a form on
  another page cannot send.
- Uploaded paths must be absolute, at most 4096 bytes, with no empty, `.` or
  `..` parts. Device names must be non-empty, at most 80 characters, without
  control characters or leading or trailing spaces, and short enough to name
  their log file (`%XX` per byte of punctuation and non-ASCII characters).
- Deleting is allowed to every signed-in browser, local or tailnet, unless
  `serve.allow_remove = false`. A lost device that is signed in can delete
  files: sign it out with `--tailscale-reset`, or turn deleting off.
- OCR, scan naming and searchable export run `pdfinfo`, `pdftotext`, `pdftoppm`,
  `tesseract` and, for some photos, `ffmpeg` directly without a shell.
  They use installed languages and run locally. For scan naming,
  `POST /api/ocr/scan-header` runs `tesseract` on the header pixels in
  memory. Searchable export and `POST /api/ocr/scan-pdf` parse PDFs
  inside the Castle process with `lopdf`. The latter accepts an unsaved
  scan and returns the searchable PDF with its text preview.
- Only images (excluding SVG), video, audio, and PDFs render inline; everything
  else downloads.
- The UI serves with `Content-Security-Policy: default-src 'self'`.
- Every file response except PDFs is served with a `sandbox` CSP (including
  downloads). PDFs are not, because Chrome refuses to display sandboxed PDFs and
  its viewer isolates PDF scripts.
