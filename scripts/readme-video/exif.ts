/**
 * Puts an EXIF block (date taken, GPS position) into a JPEG, as a camera
 * would: an APP1 segment right after the start-of-image marker.
 */

type Entry = { tag: number; type: number; count: number; value: Buffer };

const ASCII = 2;
const BYTE = 1;
const SHORT = 3;
const LONG = 4;
const RATIONAL = 5;

const ascii = (tag: number, text: string): Entry => {
  const value = Buffer.from(`${text}\0`, 'latin1');
  return { tag, type: ASCII, count: value.length, value };
};
const rationals = (tag: number, pairs: [number, number][]): Entry => {
  const value = Buffer.alloc(8 * pairs.length);
  pairs.forEach(([n, d], i) => {
    value.writeUInt32LE(n, 8 * i);
    value.writeUInt32LE(d, 8 * i + 4);
  });
  return { tag, type: RATIONAL, count: pairs.length, value };
};
const long = (tag: number, n: number): Entry => {
  const value = Buffer.alloc(4);
  value.writeUInt32LE(n);
  return { tag, type: LONG, count: 1, value };
};
const short = (tag: number, n: number): Entry => {
  const value = Buffer.alloc(4);
  value.writeUInt16LE(n);
  return { tag, type: SHORT, count: 1, value };
};

/** Degrees as degrees, minutes, seconds (to 1/100). */
const dms = (deg: number): [number, number][] => {
  const a = Math.abs(deg);
  const d = Math.floor(a);
  const m = Math.floor((a - d) * 60);
  const sec = Math.round(((a - d) * 60 - m) * 60 * 100);
  return [
    [d, 1],
    [m, 1],
    [sec, 100],
  ];
};

/** An IFD at `offset` (from the TIFF header): its bytes, values after the entries. */
function ifd(entries: Entry[], offset: number): Buffer {
  entries.sort((a, b) => a.tag - b.tag);
  const head = 2 + 12 * entries.length + 4;
  const parts: Buffer[] = [];
  let extra = offset + head;
  const table = Buffer.alloc(head);
  table.writeUInt16LE(entries.length, 0);
  entries.forEach((e, i) => {
    const at = 2 + 12 * i;
    table.writeUInt16LE(e.tag, at);
    table.writeUInt16LE(e.type, at + 2);
    table.writeUInt32LE(e.count, at + 4);
    if (e.value.length <= 4) e.value.copy(table, at + 8);
    else {
      table.writeUInt32LE(extra, at + 8);
      const padded = e.value.length % 2 ? Buffer.concat([e.value, Buffer.alloc(1)]) : e.value;
      parts.push(padded);
      extra += padded.length;
    }
  });
  return Buffer.concat([table, ...parts]);
}

export function withExif(
  jpeg: Buffer,
  { taken, lat, lon, make, model }: { taken: string; lat: number; lon: number; make: string; model: string },
): Buffer {
  if (jpeg[0] !== 0xff || jpeg[1] !== 0xd8) throw new Error('not a JPEG');
  // IFD0 holds pointers to the Exif and GPS IFDs; their offsets depend on its size.
  const ifd0Entries = (exifAt: number, gpsAt: number) => [
    ascii(0x010f, make),
    ascii(0x0110, model),
    short(0x0112, 1),
    long(0x8769, exifAt),
    long(0x8825, gpsAt),
  ];
  const ifd0Size = ifd(ifd0Entries(0, 0), 8).length;
  const exifAt = 8 + ifd0Size;
  const exifIfd = ifd([ascii(0x9003, taken), ascii(0x9004, taken)], exifAt);
  const gpsAt = exifAt + exifIfd.length;
  const gpsIfd = ifd(
    [
      { tag: 0, type: BYTE, count: 4, value: Buffer.from([2, 3, 0, 0]) },
      ascii(1, lat >= 0 ? 'N' : 'S'),
      rationals(2, dms(lat)),
      ascii(3, lon >= 0 ? 'E' : 'W'),
      rationals(4, dms(lon)),
    ],
    gpsAt,
  );
  const header = Buffer.from([0x49, 0x49, 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00]);
  const tiff = Buffer.concat([header, ifd(ifd0Entries(exifAt, gpsAt), 8), exifIfd, gpsIfd]);
  const payload = Buffer.concat([Buffer.from('Exif\0\0', 'latin1'), tiff]);
  const app1 = Buffer.alloc(4);
  app1.writeUInt16BE(0xffe1, 0);
  app1.writeUInt16BE(payload.length + 2, 2);
  return Buffer.concat([jpeg.subarray(0, 2), app1, payload, jpeg.subarray(2)]);
}
