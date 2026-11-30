// Web Mercator, the offline basemap and the areas drawn on the map.
//
// World coordinates: x from 0 (180° W) to 1 (180° E), y from 0 (85° N) to 1
// (85° S). The map draws them at 256 × 2^zoom pixels per world.

import worldUrl from './world.json?url';

export const MAX_LAT = 85.05112878;
const EARTH_RADIUS_KM = 6371;

export function toWorld(lat: number, lon: number): [number, number] {
  const phi = (Math.max(-MAX_LAT, Math.min(MAX_LAT, lat)) * Math.PI) / 180;
  return [(lon + 180) / 360, (1 - Math.log(Math.tan(Math.PI / 4 + phi / 2)) / Math.PI) / 2];
}

/** Longitude not wrapped: x outside 0..1 is another copy of the world. */
export function fromWorld(x: number, y: number): {lat: number; lon: number} {
  const lat = (Math.atan(Math.sinh(Math.PI * (1 - 2 * y))) * 180) / Math.PI;
  return {lat, lon: x * 360 - 180};
}

/** Into -180..180. */
export function wrapLon(lon: number): number {
  return ((((lon + 180) % 360) + 360) % 360) - 180;
}

export function distanceKm(lat1: number, lon1: number, lat2: number, lon2: number): number {
  const rad = Math.PI / 180;
  const dp = (lat2 - lat1) * rad;
  const dl = (lon2 - lon1) * rad;
  const a =
    Math.sin(dp / 2) ** 2 + Math.cos(lat1 * rad) * Math.cos(lat2 * rad) * Math.sin(dl / 2) ** 2;
  return 2 * EARTH_RADIUS_KM * Math.asin(Math.sqrt(Math.min(1, a)));
}

/** World units per km east-west at this latitude. */
export function worldPerKm(lat: number): number {
  // Mercator ends at MAX_LAT; at the poles the scale would be infinite.
  const phi = (Math.max(-MAX_LAT, Math.min(MAX_LAT, lat)) * Math.PI) / 180;
  return 1 / (2 * Math.PI * EARTH_RADIUS_KM * Math.cos(phi));
}

/** A box searched with `within`: SOUTH,WEST,NORTH,EAST; west > east crosses 180°. */
export type Box = {south: number; west: number; north: number; east: number};

/** A circle searched with `near` (LAT,LON) and `radius` (km). */
export type Circle = {lat: number; lon: number; km: number};

const round = (x: number) => Number(x.toFixed(5));

export function boxParam(b: Box): string {
  return [b.south, b.west, b.north, b.east].map(round).join(',');
}

/**
 * A decimal number, as the server reads one: not the empty string Number()
 * takes for 0, nor the hex, octal and binary numbers it takes.
 */
function number(t: string): number | null {
  const x = /^[+-]?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i.test(t.trim()) ? Number(t) : NaN;
  return Number.isFinite(x) ? x : null;
}

const isLat = (x: number) => x >= -90 && x <= 90;
const isLon = (x: number) => x >= -180 && x <= 180;

/** What the server takes for `within` (`parse_area`), or null. */
export function parseBox(s: string): Box | null {
  const n = s.split(',').map(number);
  if (n.length !== 4 || n.some(x => x == null)) return null;
  const [south, west, north, east] = n as number[];
  const ok = isLat(south) && isLat(north) && isLon(west) && isLon(east) && south <= north;
  return ok ? {south, west, north, east} : null;
}

/** Coordinates given as `LAT,LON`, or the ones a place name was taken to be. */
export function parseCircle(near: string, radius: string, nearPlace: string | null): Circle | null {
  const km = radius.trim() === '' ? 5 : number(radius);
  if (km == null || km < 0 || near.trim() === '') return null;
  // Coordinates as the server reads them (`parse_near`), else a place's.
  const parts = near.split(',');
  const given = parts.length === 2 ? parts.map(number) : null;
  const placed = nearPlace != null ? /\((-?[\d.]+), (-?[\d.]+)\)$/.exec(nearPlace) : null;
  const [lat, lon] =
    given != null && given.every(x => x != null)
      ? (given as number[])
      : placed != null
        ? [Number(placed[1]), Number(placed[2])]
        : [NaN, NaN];
  return isLat(lat) && isLon(lon) ? {lat, lon, km} : null;
}

export function nearParam(c: Circle): string {
  return `${round(c.lat)},${round(c.lon)}`;
}

export function radiusParam(c: Circle): string {
  return String(Number(c.km.toPrecision(3)));
}

export type Country = {
  name: string;
  /** Where its name goes, in world coordinates. */
  label: [number, number];
  /** Natural Earth's label rank: 1 for the largest countries. */
  rank: number;
  /** Its outlines, in world coordinates. */
  path: Path2D;
};

type WorldFile = {
  scale: number;
  countries: {name: string; label: [number, number]; rank: number; rings: number[][]}[];
};

let world: Promise<Country[]> | null = null;

/** Natural Earth countries, bundled with castle: loaded from castle itself, once. */
export function loadWorld(): Promise<Country[]> {
  world ??= fetch(worldUrl)
    .then(res => {
      if (!res.ok) throw new Error(`basemap: ${res.status}`);
      return res.json() as Promise<WorldFile>;
    })
    .then(decode)
    .catch((e: unknown) => {
      world = null;
      throw e;
    });
  return world;
}

function decode(file: WorldFile): Country[] {
  return file.countries.map(c => {
    const path = new Path2D();
    for (const ring of c.rings) {
      let lon = 0;
      let lat = 0;
      for (let i = 0; i < ring.length; i += 2) {
        lon += ring[i];
        lat += ring[i + 1];
        const [x, y] = toWorld(lat / file.scale, lon / file.scale);
        if (i === 0) path.moveTo(x, y);
        else path.lineTo(x, y);
      }
      path.closePath();
    }
    return {name: c.name, label: toWorld(c.label[1], c.label[0]), rank: c.rank, path};
  });
}
