// The castle serve API. Every call but `signIn` needs the session cookie.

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
  taken_at: string | null;
  paths: string[];
};

export type FindReply = {
  hits: Hit[];
  truncated: boolean;
  /** The place a Near name resolved to, with its coordinates. */
  near_place: string | null;
};

export type SourceRef = {device: string; path: string};

export type Blob = {
  hash: string;
  size: number;
  kind: Kind;
  mime: string | null;
  first_seen: number;
  taken_at: string | null;
  taken_source: string | null;
  lat: number | null;
  lon: number | null;
  camera: string | null;
  sources: SourceRef[];
  text: string | null;
  text_truncated: boolean;
  name: string;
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
  path: string;
  mime: string;
  kind: Kind | null;
  /** Only files without indexed text, such as scanned PDFs. */
  noText: boolean;
  after: string;
  before: string;
  near: string;
  radius: string;
};

export const NO_FILTERS: Filters = {
  text: '',
  path: '',
  mime: '',
  kind: null,
  noText: false,
  after: '',
  before: '',
  near: '',
  radius: '',
};

/** What results are ordered by; results without the value come last. */
export type SortKey = 'taken' | 'name' | 'size' | 'type' | 'added';

export const SORT_KEYS: {value: SortKey; label: string}[] = [
  {value: 'taken', label: 'Date taken'},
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

async function errorMessage(res: Response): Promise<string> {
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

export function find(
  filters: Filters,
  sort: Sort,
  limit: number,
  signal?: AbortSignal,
): Promise<FindReply> {
  const {noText, ...rest} = filters;
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(rest)) {
    if (value != null && value.trim() !== '') {
      params.set(key, value.trim());
    }
  }
  if (noText) {
    params.set('no_text', 'true');
  }
  params.set('sort', sort.key);
  params.set('order', sort.isDescending ? 'desc' : 'asc');
  params.set('limit', String(limit));
  return get(`/api/find?${params}`, signal);
}

export function blob(hash: string, signal?: AbortSignal): Promise<Blob> {
  return get(`/api/blobs/${hash}`, signal);
}

export function stats(signal?: AbortSignal): Promise<Stats> {
  return get('/api/stats', signal);
}

export function dups(limit: number, signal?: AbortSignal): Promise<Dup[]> {
  return get(`/api/dups?limit=${limit}`, signal);
}

/** Types castle makes previews of; see `thumb::supports` in src/thumb.rs. */
const PREVIEW_TYPES = new Set([
  'image/jpeg',
  'image/png',
  'image/gif',
  'image/webp',
  'image/tiff',
  'image/bmp',
]);

export function hasThumbnail(mime: string | null): boolean {
  return mime != null && PREVIEW_TYPES.has(mime);
}

/** A JPEG at most 320 pixels on each side. */
export function thumbnailUrl(hash: string): string {
  return `/api/blobs/${hash}/thumbnail`;
}

export function contentUrl(hash: string, download = false): string {
  return `/api/blobs/${hash}/content${download ? '?download=1' : ''}`;
}
