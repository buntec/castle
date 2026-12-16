import type {AudioMeta} from './api';

const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];

/** Like castle's CLI: 512 B, 1.5 KiB. */
export function bytes(n: number): string {
  let v = n;
  let i = 0;
  while (Math.abs(v) >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i += 1;
  }
  return i === 0 ? `${n} B` : `${v.toFixed(1)} ${UNITS[i]}`;
}

export function count(n: number): string {
  return n.toLocaleString();
}

export function percent(part: number, whole: number): string {
  return whole > 0 ? `${((100 * part) / whole).toFixed(1)}%` : '–';
}

/** Capture times are ISO-8601 local times, maybe with an offset. */
export function takenAt(iso: string | null): string {
  return iso == null ? '–' : iso.replace('T', ' ');
}

/**
 * What a file's `taken_at` is called on its own: a document or audio file's
 * date, a photo or video's capture time. Lists of mixed kinds say Date, with
 * `DATE_INFO` (`components/headerTips.tsx`) to explain it.
 */
export function takenLabel(kind: string): string {
  return kind === 'document' || kind === 'audio' ? 'Date' : 'Taken';
}

const pad = (n: number) => String(n).padStart(2, '0');

function duration(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  const seconds = Math.floor(ms / 1000);
  const minutes = Math.floor(seconds / 60);
  const prefix = minutes < 60 ? minutes : `${Math.floor(minutes / 60)}:${pad(minutes % 60)}`;
  return `${prefix}:${pad(seconds % 60)}`;
}

/** Rows for the details panel. A file can give a total without a position. */
export function audioDetails(audio: AudioMeta | null): [string, string][] {
  if (audio == null) return [];
  const rows: [string, string][] = [];
  function add(label: string, value: string | null) {
    if (value) rows.push([label, value]);
  }
  function position(label: string, n: number | null, total: number | null) {
    if (n != null) add(label, total == null ? String(n) : `${n} of ${total}`);
    else if (total != null) add(`${label} total`, String(total));
  }

  add('Title', audio.title);
  add(audio.artists.length === 1 ? 'Artist' : 'Artists', audio.artists.join('; '));
  add('Album', audio.album);
  add('Album artist', audio.album_artist);
  position('Track', audio.track, audio.track_total);
  position('Disc', audio.disc, audio.disc_total);
  add('Released', audio.released);
  add(audio.genres.length === 1 ? 'Genre' : 'Genres', audio.genres.join(', '));
  add(audio.composers.length === 1 ? 'Composer' : 'Composers', audio.composers.join('; '));
  add('Comment', audio.comment);
  if (audio.duration_ms != null) add('Duration', duration(audio.duration_ms));
  return rows;
}

/**
 * Unix seconds as local time, shaped like `takenAt`: 2019-06-14 12:30:00.
 * Years before 0 get a minus sign (-0002); seconds beyond what a Date can
 * hold are shown as they are.
 */
export function unixDate(seconds: number): string {
  const d = new Date(seconds * 1000);
  if (Number.isNaN(d.getTime())) return `${seconds} (unix)`;
  const y = d.getFullYear();
  const year = `${y < 0 ? '-' : ''}${String(Math.abs(y)).padStart(4, '0')}`;
  const date = `${year}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  return `${date} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** `/a/b/c.jpg` → [`c.jpg`, `/a/b`] */
export function splitPath(path: string): [string, string] {
  const i = path.lastIndexOf('/');
  return i < 0 ? [path, ''] : [path.slice(i + 1), path.slice(0, i) || '/'];
}

export function shortHash(hash: string): string {
  return hash.slice(0, 12);
}
