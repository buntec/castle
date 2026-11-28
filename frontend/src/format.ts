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

export function unixDate(seconds: number): string {
  return new Date(seconds * 1000).toLocaleString();
}

/** `/a/b/c.jpg` → [`c.jpg`, `/a/b`] */
export function splitPath(path: string): [string, string] {
  const i = path.lastIndexOf('/');
  return i < 0 ? [path, ''] : [path.slice(i + 1), path.slice(0, i) || '/'];
}

export function shortHash(hash: string): string {
  return hash.slice(0, 12);
}
