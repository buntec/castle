// The castle serve API. Every call but `signIn` and `pair` needs the session cookie.

import type {TagReply} from './tags';

export type Kind =
  | 'image'
  | 'video'
  | 'audio'
  | 'document'
  | 'text'
  | 'archive'
  | 'other';

export const KINDS: Kind[] = [
  'image',
  'video',
  'audio',
  'document',
  'text',
  'archive',
  'other',
];

export type Hit = {
  hash: string;
  size: number;
  kind: Kind;
  mime: string | null;
  /** Unix seconds of the first ingest since the last removal: what `added` sorts by. */
  first_seen: number;
  taken_at: string | null;
  /** As text: bytes that are not UTF-8 as `\xNN`. */
  paths: string[];
  /** The exact bytes of `paths` in hex, where the text does not say them; only when one does not. */
  paths_hex?: (string | null)[];
  /** Sorted, ignoring case. */
  tags: string[];
  /** Where it was taken: as corrected, else as the file says. */
  lat: number | null;
  lon: number | null;
};

export type FindReply = {
  hits: Hit[];
  truncated: boolean;
  /** The place a Near name resolved to, with its coordinates. */
  near_place: string | null;
};

export type SourceRef = {
  device: string;
  path: string;
  /** The path's exact bytes in hex, only when `path` does not say them. */
  path_hex?: string;
};

export type Blob = {
  hash: string;
  size: number;
  kind: Kind;
  mime: string | null;
  first_seen: number;
  taken_at: string | null;
  /** exif, metadata (videos, audio, documents), filename or corrected (set by hand). */
  taken_source: string | null;
  lat: number | null;
  lon: number | null;
  /** Whether lat and lon were set by hand. */
  location_corrected: boolean;
  /** What the file's metadata says, where it was corrected. */
  found: Found | null;
  camera: string | null;
  /** Sorted, ignoring case. */
  tags: string[];
  sources: SourceRef[];
  /** What a document or book says about itself (EPUB, MOBI, FB2 metadata). */
  doc: DocMeta | null;
  audio: AudioMeta | null;
  text: string | null;
  text_truncated: boolean;
  /** The name export gives it, as text: bytes that are not UTF-8 as `\xNN`. */
  name: string;
  /** The name's exact bytes in hex, only when `name` does not say them. */
  name_hex?: string;
  /** Photos that look like this one, closest first. */
  similar: SimilarPhoto[];
  /** Whether OCR reads it; null for files it never reads (PDFs with a text layer too). */
  ocr: OcrState | null;
};

export type OcrState = {
  source: OcrSource;
  /** OCRed before: its text is kept, and it is not OCRed again. */
  kept: boolean;
};

/** What OCR reads: a scanned PDF, or a photo of a document. */
export type OcrSource = 'pdf' | 'image';

export type SimilarPhoto = {
  hash: string;
  size: number;
  mime: string | null;
  taken_at: string | null;
  has_location: boolean;
  tags: string[];
  path_count: number;
  /** Bits in which the perceptual hashes differ, of 64. */
  distance: number;
  sources: SourceRef[];
};

export type AudioMeta = {
  title: string | null;
  artists: string[];
  album: string | null;
  album_artist: string | null;
  track: number | null;
  track_total: number | null;
  disc: number | null;
  disc_total: number | null;
  released: string | null;
  genres: string[];
  composers: string[];
  comment: string | null;
  duration_ms: number | null;
};

export type DocMeta = {
  title: string | null;
  authors: string[];
  /** A language tag as given, e.g. `en`. */
  language: string | null;
  publisher: string | null;
  /** As precise as the file says: `2019`, `2019-06` or `2019-06-14`. */
  published: string | null;
  /** Digits (and X), check digit verified. */
  isbn: string | null;
  /** Its own identifier, when not an ISBN. */
  identifier: string | null;
  subjects: string[];
  /** Plain text. */
  description: string | null;
  /** When it was created and last modified, as its metadata says (Office
   * documents): same form as `taken_at`. */
  created: string | null;
  modified: string | null;
};

export type Found = {
  taken_at: string | null;
  taken_source: string | null;
  lat: number | null;
  lon: number | null;
};

export type TagCount = {tag: string; count: number};

/** For each field: undefined leaves it, null undoes its correction. */
export type CorrectionChange = {
  /** 2019-06-14 12:30, 2019-06-14, 2019-06 or 2019. */
  taken_at?: string | null;
  /** A city or town, or LAT,LON. */
  location?: string | null;
};

export type CorrectionReply = Blob & {
  /** The place a location name was taken to be, with its coordinates. */
  place: string | null;
};

export type Group = {name: string; count: number; bytes: number};

export type Stats = {
  sources: number;
  source_bytes: number;
  blobs: number;
  blob_bytes: number;
  by_kind: Group[];
  images: Coverage;
  videos: Coverage;
  documents: number;
  documents_with_text: number;
  /** Documents with a date, and how many of them got it from the file name. */
  documents_with_date: number;
  documents_date_from_name: number;
  texts: number;
  texts_indexed: number;
  top_types: Group[];
};

/** How many photos or videos have a capture time and a location. */
export type Coverage = {
  count: number;
  with_time: number;
  /** Of `with_time`, how many got it from the file name. */
  time_from_name: number;
  with_gps: number;
};

export type Dup = {
  hash: string;
  size: number;
  copies: number;
  sources: SourceRef[];
};

export type Filters = {
  text: string;
  /** Part of a path, or with `pathGlob` a glob the whole path matches. */
  path: string;
  /** Whether `path` is a glob (`path_glob`), not a literal (`path`). */
  pathGlob: boolean;
  mime: string;
  artist: string;
  album: string;
  kind: Kind | null;
  /** Only files without indexed text, such as scanned PDFs. */
  noText: boolean;
  after: string;
  before: string;
  near: string;
  radius: string;
  /** SOUTH,WEST,NORTH,EAST: taken within this box (drawn on the map). */
  within: string;
  /** Files that have all of these tags. */
  tags: string[];
};

export const NO_FILTERS: Filters = {
  text: '',
  path: '',
  pathGlob: false,
  mime: '',
  artist: '',
  album: '',
  kind: null,
  noText: false,
  after: '',
  before: '',
  near: '',
  radius: '',
  within: '',
  tags: [],
};

/** Whether any filter narrows the search. `pathGlob` alone does not: it
 *  only says how `path` is read. */
export function hasAnyFilter(f: Filters): boolean {
  return filterParams(f, false).size > 0;
}

/** What results are ordered by; results without the value come last. */
export type SortKey = 'taken' | 'name' | 'size' | 'type' | 'added';

export const SORT_KEYS: {value: SortKey; label: string}[] = [
  {value: 'taken', label: 'Date'},
  {value: 'name', label: 'Name'},
  {value: 'size', label: 'Size'},
  {value: 'type', label: 'MIME type'},
  {value: 'added', label: 'Date added'},
];

export type Sort = {key: SortKey; isDescending: boolean};

export const DEFAULT_SORT: Sort = {key: 'taken', isDescending: false};

/** The browser has no session: it must open the link castle serve printed. */
export class SignedOut extends Error {}

/** An API error, with the server's explanation. */
export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function get<T>(url: string, signal?: AbortSignal): Promise<T> {
  const res = await fetch(url, {signal, credentials: 'same-origin'});
  if (res.status === 401) {
    throw new SignedOut();
  }
  if (!res.ok) {
    throw new ApiError(res.status, await errorMessage(res));
  }
  return (await res.json()) as T;
}

/** A request with a JSON body (most change something); replies with JSON. */
async function send<T>(
  method: 'POST' | 'PUT',
  url: string,
  body: unknown,
  signal?: AbortSignal,
): Promise<T> {
  const res = await sendRequest(method, url, body, signal);
  return (await res.json()) as T;
}

async function sendRequest(
  method: 'POST' | 'PUT',
  url: string,
  body: unknown,
  signal?: AbortSignal,
): Promise<Response> {
  const res = await fetch(url, {
    method,
    signal,
    credentials: 'same-origin',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(body),
  });
  if (res.status === 401) {
    throw new SignedOut();
  }
  if (!res.ok) {
    throw new ApiError(res.status, await errorMessage(res));
  }
  return res;
}

export async function errorMessage(res: Response): Promise<string> {
  try {
    const body = (await res.json()) as {error?: string};
    return body.error ?? res.statusText;
  } catch {
    return res.statusText;
  }
}

export async function signIn(token: string): Promise<void> {
  const res = await fetch('/api/session', {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({token}),
  });
  if (!res.ok) {
    throw new ApiError(res.status, await errorMessage(res));
  }
}

/** Whether `castle serve --tailscale` serves the tailnet, and where. */
export type TailnetStatus =
  | {state: 'off'}
  | {state: 'starting'}
  | {state: 'serving'; url: string}
  | {state: 'error'; message: string};

export function tailnetStatus(signal?: AbortSignal): Promise<TailnetStatus> {
  return get<TailnetStatus>('/api/tailnet', signal);
}

/** A one-time code that signs a device in on the tailnet. */
export type PairingCode = {
  /** As typed: `ABCDE-FGHJK`. */
  code: string;
  /** Opens the sign-in page with the code filled in: the QR code's content. */
  link: string;
  /** The tailnet URL, to type the code into. */
  url: string;
  /** Seconds it works for. */
  expires_in: number;
};

export function newPairingCode(): Promise<PairingCode> {
  return send<PairingCode>('POST', '/api/tailnet/codes', {});
}

/** On the tailnet: trade a one-time code for the session cookie. */
export async function pair(code: string): Promise<void> {
  const res = await fetch('/api/pair', {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({code}),
  });
  if (!res.ok) {
    throw new ApiError(res.status, await errorMessage(res));
  }
}

/** The query string of a search's filters, as /api/find, /api/timeline and
 *  /api/folders take them. */
export function filterParams(filters: Filters, located: boolean): URLSearchParams {
  const {noText, tags, path, pathGlob, ...rest} = filters;
  const params = new URLSearchParams();
  if (tags.length > 0) {
    // Tags cannot contain commas.
    params.set('tags', tags.join(','));
  }
  if (path.trim() !== '') {
    params.set(pathGlob ? 'path_glob' : 'path', path.trim());
  }
  for (const [key, value] of Object.entries(rest)) {
    if (value != null && value.trim() !== '') {
      params.set(key, value.trim());
    }
  }
  if (noText) {
    params.set('no_text', 'true');
  }
  if (located) {
    params.set('located', 'true');
  }
  return params;
}

/** Whether a search failed for its path glob (`path_glob`), which the
 *  server refuses with globset's message. */
export function isGlobError(e: ApiError | null): boolean {
  return e != null && e.status === 400 && e.message.startsWith('error parsing glob');
}

/** A device in the Folders view: its paths whose current content matches. */
export type FolderDevice = {name: string; files: number; bytes: number};

export type Folder = {
  /** Relative to the folder listed, several levels where they hold nothing
   *  else (`sam/Pictures`); under a device, the absolute path. */
  name: string;
  /** The name's exact bytes in hex, only when `name` does not say them. */
  name_hex?: string;
  /** Its exact bytes, ending in `/`, in hex, always: how to list it. */
  dir: string;
  /** As text (`\xNN` for bytes that are not UTF-8), ending in `/`. */
  path: string;
  /** The path's exact bytes in hex, only when `path` does not say them. */
  path_hex?: string;
  files: number;
  bytes: number;
};

/** One content a path has had. */
export type FileVersion = {
  hash: string;
  size: number;
  /** Unix seconds, of the source file. */
  mtime: number | null;
  /** First and latest ingest of this content at this path. */
  first_at: number;
  last_at: number;
  kind: Kind;
  mime: string | null;
  /** When the content was taken (a document: its date), as corrected, else as the file says. */
  taken_at: string | null;
};

export type FolderFile = {
  /** As text: bytes that are not UTF-8 as `\xNN`. */
  name: string;
  /** The name's exact bytes in hex, only when `name` does not say them. */
  name_hex?: string;
  path: string;
  /** The path's exact bytes in hex, only when `path` does not say them. */
  path_hex?: string;
  /** Latest ingest first: the first is the current content. */
  versions: FileVersion[];
};

export type FolderListing = {
  folders: Folder[];
  /** A page of the folder's files, by name. */
  files: FolderFile[];
  /** Files after this page. */
  more_files: number;
};

/** The devices with files that match the filters, and the place Near named. */
export function folderDevices(
  filters: Filters,
  signal?: AbortSignal,
): Promise<{devices: FolderDevice[]; near_place: string | null}> {
  return get(`/api/folders?${filterParams(filters, false).toString()}`, signal);
}

/** What is in a folder (`dir` in hex; empty: the device's top), of what matches. */
export function folderListing(
  filters: Filters,
  device: string,
  dir: string,
  offset: number,
  signal?: AbortSignal,
): Promise<FolderListing> {
  const params = filterParams(filters, false);
  params.set('device', device);
  if (dir !== '') params.set('dir', dir);
  if (offset > 0) params.set('offset', String(offset));
  return get(`/api/folders?${params.toString()}`, signal);
}

/** What a folder's zip would hold (`folderZipSummary`). */
export type ZipSummary = {
  /** The archive's file name: the folder's (or device's) name, `.zip`. */
  name: string;
  files: number;
  bytes: number;
  /** Paths left out because they lack a filename or contain `.` or `..` parts. */
  skipped: number;
};

/** The query of a folder's zip: the tree's filters, the folder (`dir` in
 *  hex; empty: the whole device) and whether older versions come along. */
function zipParams(
  filters: Filters,
  device: string,
  dir: string,
  versions: boolean,
): URLSearchParams {
  const params = filterParams(filters, false);
  params.set('device', device);
  if (dir !== '') params.set('dir', dir);
  if (versions) params.set('versions', 'true');
  return params;
}

/** How many files a folder's zip holds and their size, without making it. */
export function folderZipSummary(
  filters: Filters,
  device: string,
  dir: string,
  versions: boolean,
  signal?: AbortSignal,
): Promise<ZipSummary> {
  const params = zipParams(filters, device, dir, versions);
  params.set('summary', 'true');
  return get(`/api/folders/zip?${params.toString()}`, signal);
}

/** A path content was also ingested from, outside a selection. */
export type OtherPath = {device: string; path: string; path_hex?: string};

/** What a selection in the Folders view holds (`POST /api/folders/selection`). */
export type FolderSelection = {
  /** Different contents: what an action changes. */
  files: number;
  /** Different paths selected. */
  paths: number;
  bytes: number;
  /** The files, unless only counted or more than an action takes. */
  hits?: Hit[];
  /** The files also ingested from paths outside the selection, unless only counted. */
  elsewhere?: {
    files: number;
    /** Their hashes, with `hits`. */
    hashes?: string[];
    /** The devices of those other paths, the first of them, and how many there are. */
    devices: string[];
    other_paths: OtherPath[];
    other_path_count: number;
  };
  /** The rows given (positions in `marks` and `versions`) that select nothing. */
  unused: {marks: number[]; versions: number[]};
};

/** The files a Folders selection holds; with `summary`, only how many. */
export function folderSelection(
  filters: Filters,
  selection: {marks: unknown[]; versions: unknown[]},
  summary: boolean,
  signal?: AbortSignal,
): Promise<FolderSelection> {
  const params = filterParams(filters, false);
  return send('POST', `/api/folders/selection?${params.toString()}`, {...selection, summary}, signal);
}

/** Where to download a folder's zip: streamed, so it cannot be resumed. */
export function folderZipUrl(
  filters: Filters,
  device: string,
  dir: string,
  versions: boolean,
): string {
  return `/api/folders/zip?${zipParams(filters, device, dir, versions).toString()}`;
}

export function find(
  filters: Filters,
  sort: Sort,
  limit: number,
  signal?: AbortSignal,
  /** Only files with a location, for the map. */
  located = false,
): Promise<FindReply> {
  const params = filterParams(filters, located);
  params.set('sort', sort.key);
  params.set('order', sort.isDescending ? 'desc' : 'asc');
  params.set('limit', String(limit));
  return get(`/api/find?${params}`, signal);
}

/** A period of the timeline. */
export type TimeUnit = 'year' | 'month' | 'day';

export type TimelineReply = {
  unit: TimeUnit;
  /** Periods with files, in order: `2019`, `2019-06` or `2019-06-14`. */
  buckets: {period: string; count: number}[];
  /** Files without a capture time. */
  undated: number;
  /** Files whose capture time is less precise than `unit`, such as just a year. */
  imprecise: number;
};

/**
 * How all files a search finds spread over time, whatever the page shown.
 * `auto`: the finer of the units the date range and the files' dates call
 * for; the reply says which.
 */
export function timeline(
  filters: Filters,
  unit: TimeUnit | 'auto',
  signal?: AbortSignal,
  located = false,
): Promise<TimelineReply> {
  const params = filterParams(filters, located);
  params.set('unit', unit);
  return get(`/api/timeline?${params}`, signal);
}

export function blob(hash: string, signal?: AbortSignal): Promise<Blob> {
  return get(`/api/blobs/${hash}`, signal);
}

/** Give a file exactly these tags: all of them, not one change. */
export function setTags(hash: string, tags: string[]): Promise<Blob> {
  return send('PUT', `/api/blobs/${hash}/tags`, {tags});
}

export function correct(hash: string, change: CorrectionChange): Promise<CorrectionReply> {
  return send('POST', `/api/blobs/${hash}/corrections`, change);
}

/** One change to many files. Tags are added or removed; corrections as in `CorrectionChange`. */
export type BatchChange = CorrectionChange & {
  add_tags?: string[];
  remove_tags?: string[];
};

export type BatchReply = {
  /** Files found, of those named. */
  files: number;
  /** Full hashes of the files that changed; the others already were as asked. */
  changed: string[];
  /** Changes written to the log. */
  records: number;
  /** For each tag added or removed, the files that gained or lost it. */
  tag_changes: {tag: string; added: boolean; hashes: string[]}[];
  /** Files not found, such as one removed meanwhile. */
  errors: {hash: string; error: string}[];
  /** The place a location name was taken to be, with its coordinates. */
  place: string | null;
};

/** Make one change to all of these files, in one write. */
export function batch(hashes: string[], change: BatchChange): Promise<BatchReply> {
  return send('POST', '/api/batch', {hashes, ...change});
}

export type RemoveReply = {
  /** Hashes of the files removed. */
  removed: string[];
  /** Their total size. */
  bytes: number;
  /** Files not found, such as one removed meanwhile. */
  errors: {hash: string; error: string}[];
  /** The log still has their history, which `castle reindex` tries again to forget. */
  warning: string | null;
};

/**
 * Permanently remove files from the store, as `castle remove` does. `confirm`
 * is how many different files the user confirmed; the server refuses a
 * request naming a different number.
 */
export function removeFiles(hashes: string[], confirm: number): Promise<RemoveReply> {
  return send('POST', '/api/remove', {hashes, confirm});
}

export type OcrStatus = 'queued' | 'running' | 'done' | 'no_text' | 'failed' | 'cancelled';

export type OcrJob = {
  id: number;
  hash: string;
  name: string;
  source: OcrSource;
  /** Tesseract languages, as deu+eng. */
  lang: string;
  status: OcrStatus;
  error: string | null;
};

export type OcrLanguages = {
  /** OCR can run: its tools are installed. */
  available: boolean;
  /** Why not, if it cannot. */
  error: string | null;
  /** Languages tesseract has data for. */
  languages: string[];
  /** Used when a request names none, as deu+eng. */
  default: string;
};

export type OcrReply = {
  /** A job for each file queued, or the one already queued or running for it. */
  jobs: OcrJob[];
  /** Files not queued, and why. */
  errors: {hash: string; error: string}[];
};

export function ocrLanguages(signal?: AbortSignal): Promise<OcrLanguages> {
  return get('/api/ocr/languages', signal);
}

/** Every OCR job the server remembers, oldest first. */
export async function ocrJobs(signal?: AbortSignal): Promise<OcrJob[]> {
  return (await get<{jobs: OcrJob[]}>('/api/ocr', signal)).jobs;
}

/**
 * OCR files never OCRed. Photos only with `images`: they are OCRed only
 * when asked for. Replies at once; the jobs run in the background.
 */
export function ocr(hashes: string[], lang: string | null, images: boolean): Promise<OcrReply> {
  return send('POST', '/api/ocr', {hashes, lang, images});
}

export function cancelOcr(id: number): Promise<OcrJob> {
  return send('POST', `/api/ocr/${id}/cancel`, {});
}

/** Cancel every OCR job waiting, in one request. */
export function cancelWaitingOcr(): Promise<{cancelled: number}> {
  return send('POST', '/api/ocr/cancel-waiting', {});
}

/** Photo types OCR reads, as `DOCUMENT_TYPES` in src/thumb.rs. */
const OCR_PHOTO_TYPES = new Set([
  'image/jpeg',
  'image/png',
  'image/tiff',
  'image/webp',
  'image/bmp',
  'image/heif',
]);

export function isOcrPhoto(mime: string | null): boolean {
  return mime != null && OCR_PHOTO_TYPES.has(mime);
}

/** Every tag in the store, by name, with how many files have it. */
export function tags(signal?: AbortSignal): Promise<TagCount[]> {
  return get('/api/tags', signal);
}

export function stats(signal?: AbortSignal): Promise<Stats> {
  return get('/api/stats', signal);
}

export function dups(limit: number, signal?: AbortSignal): Promise<Dup[]> {
  return get(`/api/dups?limit=${limit}`, signal);
}

/**
 * Types castle makes previews of: photos (HEIC and camera RAW too) and
 * videos. The same list, in the same order, as `TYPES` in src/thumb.rs.
 */
const PREVIEW_TYPES = new Set([
  'image/jpeg',
  'image/png',
  'image/gif',
  'image/webp',
  'image/bmp',
  'image/tiff',
  'image/x-nikon-nef',
  'image/x-sony-arw',
  'image/x-pentax-pef',
  'image/x-samsung-srw',
  'image/x-adobe-dng',
  'image/x-canon-cr2',
  'image/x-canon-cr3',
  'image/x-fuji-raf',
  'image/x-olympus-orf',
  'image/x-panasonic-rw2',
  'image/heif',
  'image/avif',
  'video/mp4',
  'video/x-m4v',
  'video/quicktime',
  'video/3gpp',
  'video/3gpp2',
  'video/x-matroska',
  'video/webm',
  'video/x-msvideo',
  'video/x-ms-wmv',
  'video/mpeg',
  'video/x-flv',
]);

export function hasThumbnail(mime: string | null): boolean {
  return mime != null && PREVIEW_TYPES.has(mime);
}

/** A JPEG at most 320 pixels on each side; of a video, a frame. */
export function thumbnailUrl(hash: string): string {
  return `/api/blobs/${hash}/thumbnail`;
}

export function contentUrl(hash: string, download = false): string {
  return `/api/blobs/${hash}/content${download ? '?download=1' : ''}`;
}

export async function searchablePdf(hash: string, lang: string, signal: AbortSignal) {
  const res = await sendRequest('POST', `/api/blobs/${hash}/searchable`, {lang}, signal);
  return {pdf: await res.blob(), emptyPages: res.headers.get('x-castle-empty-pages') ?? ''};
}

/** What *Add files* starts with. */
export type IngestInfo = {
  /** `ocr.on_ingest`: OCR of new scans starts ticked. */
  ocr_on_ingest: boolean;
  /** Bytes free on the store's filesystem, if known. */
  free_bytes: number | null;
};

export function ingestInfo(signal?: AbortSignal): Promise<IngestInfo> {
  return get<IngestInfo>('/api/ingest', signal);
}

/** For each file: it need not be sent, as unchanged since it was last added. */
export type CheckReply = {
  unchanged: boolean[];
  /** For each file not to send, its content, to tag (`ingestTag`); else null. */
  hashes: (string | null)[];
};

export function ingestCheck(
  device: string,
  files: {path: string; size: number; modified: number}[],
  signal?: AbortSignal,
): Promise<CheckReply> {
  return send<CheckReply>('POST', '/api/ingest/check', {device, files}, signal);
}

/** Most hashes `ingestTag` takes at once (`web_ingest::MAX_TAG`). */
export const MAX_TAG = 10_000;

/** Tag the content of files not sent, as unchanged, as uploads tag theirs:
 *  logged under `device`. */
export function ingestTag(
  device: string,
  tags: string[],
  hashes: string[],
  signal?: AbortSignal,
): Promise<TagReply> {
  return send<TagReply>('POST', '/api/ingest/tag', {device, tags, hashes}, signal);
}

export type UploadStatus = 'stored' | 'known' | 'removed' | 'excluded' | 'interrupted' | 'failed';

export type UploadReply = {
  /** For each file sent, in its order. */
  files: {status: UploadStatus; hash?: string; error?: string}[];
  /** What the run's tags did to these files. */
  tags: TagReply;
  /** OCR jobs queued for new scans. */
  ocr_queued: number;
  ocr_error?: string;
};

/**
 * Send files to add (`uploadBody`), telling `onProgress` how many bytes are
 * sent. XMLHttpRequest, since fetch says nothing of an upload's progress.
 * A broken connection, or a file the browser cannot read, is an ApiError
 * with status 0.
 */
export function upload(
  body: globalThis.Blob,
  onProgress: (sent: number) => void,
  signal: AbortSignal,
): Promise<UploadReply> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open('POST', '/api/ingest');
    xhr.withCredentials = true;
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    xhr.responseType = 'text';
    xhr.upload.onprogress = e => onProgress(e.loaded);
    const abort = () => xhr.abort();
    signal.addEventListener('abort', abort);
    const done = () => signal.removeEventListener('abort', abort);
    xhr.onload = () => {
      done();
      let parsed: unknown = null;
      try {
        parsed = JSON.parse(xhr.responseText);
      } catch {
        // Not JSON: the status says it.
      }
      if (xhr.status === 401) reject(new SignedOut());
      else if (xhr.status < 200 || xhr.status >= 300) {
        const message = (parsed as {error?: string} | null)?.error ?? xhr.statusText;
        reject(new ApiError(xhr.status, message));
      } else resolve(parsed as UploadReply);
    };
    xhr.onerror = () => {
      done();
      reject(
        new ApiError(0, 'Could not be sent: the connection broke, or the file could not be read'),
      );
    };
    xhr.onabort = () => {
      done();
      reject(new DOMException('Cancelled', 'AbortError'));
    };
    if (signal.aborted) {
      done();
      reject(new DOMException('Cancelled', 'AbortError'));
      return;
    }
    xhr.send(body);
  });
}

/** One optional external tool, as `castle info` reports it. */
export type ToolInfo = {
  name: string;
  /** An executable file is at `path` now. */
  found: boolean;
  /** Where it is on PATH, or the path `[tools]` gives (also when nothing is there). */
  path: string | null;
  /** Where the path came from: `[tools]` in the config file, or PATH. */
  from: 'config' | 'PATH' | null;
  package: string;
  /** What is lost without it. */
  without: string;
};

/** What this castle is and how it is set up (`castle info --json`). */
export type Info = {
  version: string;
  commit: string | null;
  store: string;
  store_exists: boolean;
  index: string;
  /** Null when there is no config file to look for (HOME is not set). */
  /** `exists`: there now; `loaded`: read when castle serve started. */
  config: {path: string; exists: boolean; loaded: boolean} | null;
  service: {
    installed: boolean | null;
    log_file: string | null;
    log_command: string | null;
  };
  tools: ToolInfo[];
  ocr_languages: string[] | null;
};

export function info(signal?: AbortSignal): Promise<Info> {
  return get('/api/info', signal);
}

export type SimilarPage = {
  total: number;
  groups: {total: number; photos: SimilarPhoto[]}[];
};

export function similarGroups(threshold: number, offset: number, signal: AbortSignal): Promise<SimilarPage> {
  return get(`/api/dups/similar?threshold=${threshold}&offset=${offset}`, signal);
}
