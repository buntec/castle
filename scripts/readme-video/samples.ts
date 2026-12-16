/**
 * The demo's files: a made-up person's photos, videos, documents and a book,
 * all generated here. Nothing comes from this machine but the tools.
 */
import { spawnSync } from 'node:child_process';
import { mkdirSync, readFileSync, utimesSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import type { Browser } from 'playwright';
import { withExif } from './exif';
import { paint, type Scene } from './paint';

/** A file to upload: where it is here, and the path it is logged under. */
export type Sample = { file: string; path: string; modified: number };

/** Every logged path starts here, under device `DEVICE`. */
export const HOME = '/Users/sam';
export const DEVICE = 'laptop';

type Trip = {
  folder: string;
  start: string;
  places: [number, number][];
  scenes: Scene[];
  first: number;
  /** Which photo also becomes a short video. */
  video?: number;
};

const trips: Trip[] = [
  {
    folder: '2019 Lisbon',
    start: '2019-06-12T09:10:00',
    places: [
      [38.7139, -9.1334],
      [38.6916, -9.216],
      [38.6979, -9.4215],
      [38.7107, -9.1295],
    ],
    scenes: ['rooftops', 'coast', 'rooftops', 'coast', 'rooftops', 'coast'],
    first: 412,
  },
  {
    folder: '2021 Iceland',
    start: '2021-09-18T11:30:00',
    places: [
      [64.1466, -21.9426],
      [63.4186, -19.006],
      [64.0784, -16.2306],
      [64.9417, -23.3058],
    ],
    scenes: ['mountains', 'lake', 'aurora', 'mountains', 'aurora', 'lake'],
    first: 1873,
    video: 4,
  },
  {
    folder: '2023 Kyoto',
    start: '2023-04-02T08:45:00',
    places: [
      [35.0116, 135.7681],
      [35.0094, 135.6668],
      [34.9671, 135.7727],
      [34.9949, 135.785],
    ],
    scenes: ['blossom', 'pagoda', 'blossom', 'pagoda', 'blossom', 'lake'],
    first: 3305,
    video: 1,
  },
  {
    folder: '2024 Cape Town',
    start: '2024-02-09T07:20:00',
    places: [
      [-33.9628, 18.4098],
      [-34.3568, 18.474],
      [-33.9249, 18.4241],
    ],
    scenes: ['mountains', 'coast', 'lake', 'coast', 'mountains'],
    first: 4120,
  },
  {
    folder: '2025 New York',
    start: '2025-10-03T17:40:00',
    places: [
      [40.7061, -73.9969],
      [40.7484, -73.9857],
      [40.6892, -74.0445],
    ],
    scenes: ['skyline', 'skyline', 'rooftops', 'skyline', 'skyline'],
    first: 5521,
  },
];

/**
 * Further versions of some photos, for the Duplicates page's *Similar
 * photos*: the next frames of a burst, copies made smaller to share (without
 * EXIF, as messengers leave them), and an edit cropped enough to match at the
 * default threshold but not at a strict one. The frame is cut from the original: `x`, `y` and
 * `size` are fractions of its width and height.
 */
type Version = { of: string; path: string; frame?: { x: number; y: number; size: number }; width: number; filter?: string; after?: number };

const versions: Version[] = [
  { of: '2025 New York/IMG_5521.jpg', path: '2025 New York/IMG_5522.jpg', frame: { x: 0.006, y: 0.004, size: 0.99 }, width: 1600, after: 1 },
  { of: '2025 New York/IMG_5521.jpg', path: '2025 New York/IMG_5523.jpg', frame: { x: 0.01, y: 0.008, size: 0.985 }, width: 1600, after: 2 },
  { of: '2025 New York/IMG_5521.jpg', path: 'Shared/New York skyline.jpg', width: 1024 },
  { of: '2024 Cape Town/IMG_4126.jpg', path: 'Shared/Cape Town lake.jpg', width: 1024 },
  { of: '2024 Cape Town/IMG_4126.jpg', path: 'Edited/IMG_4126 cropped.jpg', frame: { x: 0.05, y: 0.04, size: 0.92 }, width: 1472, filter: 'saturate(1.35) contrast(1.08)', after: 0 },
  { of: '2019 Lisbon/IMG_0415.jpg', path: 'Shared/Lisbon coast.jpg', width: 1024 },
];

/** The same bytes at a second path: an old phone's backup and some downloads. */
const copies: [from: string, to: string][] = [
  ['Pictures/2021 Iceland/VID_1886.mp4', 'Backups/Old phone/DCIM/VID_1886.mp4'],
  ['Pictures/2019 Lisbon/IMG_0412.jpg', 'Backups/Old phone/DCIM/IMG_0412.jpg'],
  ['Pictures/2019 Lisbon/IMG_0415.jpg', 'Backups/Old phone/DCIM/IMG_0415.jpg'],
  ['Pictures/2019 Lisbon/IMG_0418.jpg', 'Backups/Old phone/DCIM/IMG_0418.jpg'],
  ['Pictures/2019 Lisbon/IMG_0418.jpg', 'Pictures/Favourites/IMG_0418.jpg'],
  ['Documents/Taxes/2025-03-20 Tax return 2024.pdf', 'Downloads/Tax return 2024 (1).pdf'],
  ['Documents/Receipts/2023-11-02 Laptop receipt.pdf', 'Downloads/receipt-88-41207.pdf'],
];

const pad = (n: number, w = 2) => String(n).padStart(w, '0');
const exifTime = (d: Date) =>
  `${d.getUTCFullYear()}:${pad(d.getUTCMonth() + 1)}:${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}:${pad(d.getUTCSeconds())}`;
// Local times in EXIF: build them as if UTC so the machine's zone plays no part.
const at = (iso: string) => new Date(`${iso}Z`);

function run(cmd: string, args: string[], cwd?: string) {
  const r = spawnSync(cmd, args, { cwd, stdio: ['ignore', 'ignore', 'inherit'] });
  if (r.status !== 0) throw new Error(`${cmd} failed`);
}

export async function makeSamples(browser: Browser, dir: string): Promise<Sample[]> {
  const samples: Sample[] = [];
  const add = (rel: string, bytes: Buffer | string, modified: Date) => {
    const file = path.join(dir, HOME, rel);
    mkdirSync(path.dirname(file), { recursive: true });
    writeFileSync(file, bytes);
    utimesSync(file, modified, modified);
    samples.push({ file, path: `${HOME}/${rel}`, modified: modified.getTime() });
    return file;
  };

  const page = await browser.newPage();
  // Each photo as painted, to make further versions of it.
  const photos = new Map<string, { url: string; time: Date; exif: Omit<Parameters<typeof withExif>[1], 'taken'> }>();
  try {
    // Photos, and a video per trip from one of them.
    for (const [t, trip] of trips.entries()) {
      const first = at(trip.start);
      for (const [i, scene] of trip.scenes.entries()) {
        // A photo or two a day, at an hour that fits the light in it.
        const night = scene === 'aurora' || scene === 'skyline';
        const hour = night ? 21 + (i % 2) : 8 + ((i * 5) % 10);
        const time = new Date(
          Date.UTC(first.getUTCFullYear(), first.getUTCMonth(), first.getUTCDate() + Math.floor(i / 2), hour, (i * 23) % 60, (i * 41) % 60),
        );
        const portrait = i === 2;
        const [width, height] = portrait ? [1200, 1600] : [1600, 1200];
        const url = await page.evaluate(paint, { scene, seed: 1000 * t + i + 7, width, height });
        const jpeg = Buffer.from(url.split(',')[1], 'base64');
        const [lat, lon] = trip.places[i % trip.places.length];
        const jitter = () => ((i * 7919 + t * 104729) % 1000) / 1e5;
        const exif = { lat: lat + jitter(), lon: lon - jitter(), make: 'Demo', model: 'Cam 1' };
        const name = `${trip.folder}/IMG_${pad(trip.first + 3 * i, 4)}.jpg`;
        photos.set(name, { url, time, exif });
        const file = add(`Pictures/${name}`, withExif(jpeg, { taken: exifTime(time), ...exif }), time);
        if (i === trip.video) await video(trip, i, time, lat, lon, file, add, dir);
      }
    }
    for (const v of versions) {
      const photo = photos.get(v.of);
      if (!photo) throw new Error(`no photo ${v.of}`);
      const jpeg = Buffer.from((await page.evaluate(redraw, { url: photo.url, ...v })).split(',')[1], 'base64');
      const time = new Date(photo.time.getTime() + (v.after ?? 0) * 1000);
      // A version without `after` is a shared copy: no EXIF, so no date or place.
      add(`Pictures/${v.path}`, v.after == null ? jpeg : withExif(jpeg, { taken: exifTime(time), ...photo.exif }), time);
    }
    for (const doc of documents) {
      await page.setContent(doc.html);
      add(doc.path, await page.pdf({ format: 'A4', printBackground: true }), at(`${doc.path.match(/\d{4}-\d\d-\d\d/)![0]}T10:00:00`));
    }
    await page.setContent(`<body style="margin:0">${await scan(page)}</body>`);
    add('Documents/Scans/2020-08-14 Warranty card.pdf', await page.pdf({ format: 'A4' }), at('2020-08-14T18:02:00'));
  } finally {
    await page.close();
  }
  epub(dir, add);
  for (const [from, to] of copies) {
    const original = samples.find((s) => s.path === `${HOME}/${from}`);
    if (!original) throw new Error(`no sample ${from}`);
    add(to, readFileSync(original.file), new Date(original.modified));
  }
  return samples;
}

/** Another version of a photo: part of it, scaled and filtered, as a JPEG. Runs in the browser. */
async function redraw({ url, frame = { x: 0, y: 0, size: 1 }, width, filter = 'none' }: { url: string } & Pick<Version, 'frame' | 'width' | 'filter'>) {
  const img = new Image();
  img.src = url;
  await img.decode();
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = Math.round((width * img.height) / img.width);
  const c = canvas.getContext('2d')!;
  c.filter = filter;
  c.imageSmoothingQuality = 'high';
  const { x, y, size } = frame;
  c.drawImage(img, x * img.width, y * img.height, size * img.width, size * img.height, 0, 0, canvas.width, canvas.height);
  return canvas.toDataURL('image/jpeg', 0.85);
}

/** A short clip from a photo, slowly zooming, with a camera's date and place. */
async function video(
  trip: Trip,
  i: number,
  time: Date,
  lat: number,
  lon: number,
  photo: string,
  add: (rel: string, bytes: Buffer, modified: Date) => string,
  dir: string,
) {
  const out = path.join(dir, 'video.mp4');
  const sign = (n: number) => (n >= 0 ? '+' : '-');
  const iso6709 = `${sign(lat)}${Math.abs(lat).toFixed(4).padStart(7, '0')}${sign(lon)}${Math.abs(lon).toFixed(4).padStart(8, '0')}/`;
  const when = new Date(time.getTime() + 600_000);
  run('ffmpeg', [
    '-y',
    '-loglevel',
    'error',
    '-loop',
    '1',
    '-i',
    photo,
    '-vf',
    "scale=3200:-2,zoompan=z='min(zoom+0.0012,1.2)':x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':d=120:s=1280x960:fps=30",
    '-t',
    '4',
    '-c:v',
    'libx264',
    '-pix_fmt',
    'yuv420p',
    '-map_metadata',
    '-1',
    '-metadata',
    `creation_time=${when.toISOString()}`,
    '-metadata',
    `location=${iso6709}`,
    out,
  ]);
  add(`Pictures/${trip.folder}/VID_${pad(trip.first + 3 * i + 1, 4)}.mp4`, readFileSync(out), when);
}

/** A printed form, photographed: an image only, so the PDF has no text. */
async function scan(page: import('playwright').Page): Promise<string> {
  return page.evaluate(() => {
    const W = 1240;
    const H = 1754;
    const canvas = document.createElement('canvas');
    canvas.width = W;
    canvas.height = H;
    const c = canvas.getContext('2d')!;
    c.fillStyle = '#d9d4c7';
    c.fillRect(0, 0, W, H);
    c.translate(W / 2, H / 2);
    c.rotate(-0.012);
    c.translate(-W / 2, -H / 2);
    c.fillStyle = '#f7f3e8';
    c.fillRect(60, 50, W - 120, H - 100);
    c.fillStyle = '#26313d';
    c.font = 'bold 54px Georgia, serif';
    c.fillText('WARRANTY CARD', 140, 200);
    c.font = '30px Georgia, serif';
    const lines = [
      'Product: Espresso machine, model EM-20',
      'Serial number: 4471-0932-B',
      'Purchased: 14 August 2020',
      'Coverage: two years, parts and labour',
      '',
      'Keep this card with your receipt.',
      'Register online within 30 days.',
    ];
    lines.forEach((l, i) => c.fillText(l, 140, 320 + i * 56));
    c.strokeStyle = '#26313d';
    c.lineWidth = 2;
    for (let i = 0; i < 6; i++) {
      c.beginPath();
      c.moveTo(140, 900 + i * 90);
      c.lineTo(W - 200, 900 + i * 90);
      c.stroke();
    }
    c.font = 'italic 40px "Brush Script MT", cursive';
    c.fillText('S. Rivera', 180, 1260);
    const img = c.getImageData(0, 0, W, H);
    for (let i = 0; i < img.data.length; i += 4) {
      const n = (Math.random() - 0.5) * 18;
      img.data[i] += n;
      img.data[i + 1] += n;
      img.data[i + 2] += n;
    }
    c.putImageData(img, 0, 0);
    return `<img src="${canvas.toDataURL('image/jpeg', 0.8)}" style="width:100%;display:block">`;
  });
}

const style = `
  body { font: 11pt/1.5 Georgia, serif; color: #1f2933; margin: 48px 56px; }
  header { display: flex; justify-content: space-between; align-items: baseline;
    border-bottom: 3px solid var(--accent); padding-bottom: 10px; margin-bottom: 28px; }
  .org { font: 600 16pt/1.2 Helvetica, Arial, sans-serif; color: var(--accent); }
  h1 { font: 600 20pt/1.2 Helvetica, Arial, sans-serif; margin: 0 0 18px; }
  table { border-collapse: collapse; width: 100%; margin: 18px 0; font-family: Helvetica, Arial, sans-serif; font-size: 10pt; }
  td, th { border-bottom: 1px solid #d5dbe1; padding: 7px 4px; text-align: left; }
  th { color: #52606d; font-weight: 600; }
  td:last-child, th:last-child { text-align: right; }
  .small { color: #616e7c; font-size: 9pt; }
`;

const doc = (accent: string, org: string, title: string, body: string) => `<!doctype html><html><head>
  <meta charset="utf-8"><title>${title}</title><style>:root{--accent:${accent}}${style}</style></head>
  <body><header><span class="org">${org}</span><span class="small">${title}</span></header>
  <h1>${title}</h1>${body}</body></html>`;

const rows = (items: [string, string][], head: [string, string]) =>
  `<table><tr><th>${head[0]}</th><th>${head[1]}</th></tr>${items.map(([a, b]) => `<tr><td>${a}</td><td>${b}</td></tr>`).join('')}</table>`;

const documents: { path: string; html: string }[] = [
  {
    path: 'Documents/Home/2019-05-28 Lease agreement.pdf',
    html: doc(
      '#2f6f5e',
      'Alder Street Properties',
      'Residential Lease Agreement',
      `<p>This agreement is made between Alder Street Properties ("Landlord") and Sam Rivera ("Tenant")
      for the apartment at 14 Alder Street, Unit 3B.</p>
      <p>The term begins on 1 July 2019 and runs for twelve months. Rent is due on the first day of each
      month. The security deposit is held in a separate account and returned within thirty days of the
      end of the lease, less any amounts for damage beyond normal wear.</p>
      ${rows([['Monthly rent', '1,450.00'], ['Security deposit', '2,900.00'], ['Parking space', '90.00']], ['Item', 'Amount'])}
      <p>Pets are permitted with written consent. The tenant may not sublet without consent.</p>
      <p class="small">Signed in duplicate on 28 May 2019.</p>`,
    ),
  },
  {
    path: 'Documents/Home/2022-01-10 Home insurance policy.pdf',
    html: doc(
      '#3b5bdb',
      'Northwind Mutual',
      'Home Insurance Policy',
      `<p>Policy holder: Sam Rivera. Policy number HM-2022-55817.</p>
      <p>This policy covers the contents of the insured home against fire, water damage, theft and
      accidental breakage, subject to the conditions below.</p>
      ${rows([['Contents', '45,000.00'], ['Personal liability', '1,000,000.00'], ['Bicycles', '2,500.00'], ['Excess per claim', '250.00']], ['Cover', 'Limit'])}
      <p>Report a claim within thirty days. Keep receipts for valuable items.</p>`,
    ),
  },
  {
    path: 'Documents/Taxes/2024-03-15 Tax return 2023.pdf',
    html: doc(
      '#7048e8',
      'Revenue Office',
      'Income Tax Return 2023',
      `<p>Taxpayer: Sam Rivera. Reference 2023-TR-118204.</p>
      ${rows([['Employment income', '68,200.00'], ['Interest', '312.40'], ['Charitable donations', '-850.00'], ['Home office allowance', '-1,200.00'], ['Taxable income', '66,462.40'], ['Tax withheld', '14,906.00'], ['Refund due', '418.75']], ['Line', 'Amount'])}
      <p class="small">Filed electronically on 15 March 2024.</p>`,
    ),
  },
  {
    path: 'Documents/Taxes/2025-03-20 Tax return 2024.pdf',
    html: doc(
      '#7048e8',
      'Revenue Office',
      'Income Tax Return 2024',
      `<p>Taxpayer: Sam Rivera. Reference 2024-TR-120977.</p>
      ${rows([['Employment income', '71,050.00'], ['Interest', '402.10'], ['Charitable donations', '-900.00'], ['Taxable income', '70,552.10'], ['Tax withheld', '15,880.00'], ['Refund due', '233.40']], ['Line', 'Amount'])}
      <p class="small">Filed electronically on 20 March 2025.</p>`,
    ),
  },
  {
    path: 'Documents/Receipts/2023-11-02 Laptop receipt.pdf',
    html: doc(
      '#e8590c',
      'Corner Computers',
      'Receipt',
      `<p>Order 88-41207, paid by card.</p>
      ${rows([['Laptop, 14-inch, 32 GB', '1,899.00'], ['Sleeve', '39.00'], ['Two-year warranty', '149.00'], ['Total', '2,087.00']], ['Item', 'Price'])}
      <p class="small">Thank you for shopping with us. Returns within 30 days with this receipt.</p>`,
    ),
  },
  {
    path: 'Documents/Travel/2021-09-12 Flight booking Reykjavik.pdf',
    html: doc(
      '#0b7285',
      'Northern Air',
      'Booking Confirmation',
      `<p>Passenger: Sam Rivera. Booking reference QX7RTA.</p>
      ${rows([['18 Sep 2021 · Departure 07:40', 'Arrival 10:55'], ['25 Sep 2021 · Departure 12:15', 'Arrival 17:30']], ['Outbound and return', ''])}
      <p>One checked bag of 23 kg is included. Check-in opens 24 hours before departure.</p>`,
    ),
  },
];

function epub(dir: string, add: (rel: string, bytes: Buffer | string, modified: Date) => string) {
  const book = path.join(dir, 'epub');
  const files: Record<string, string> = {
    mimetype: 'application/epub+zip',
    'META-INF/container.xml': `<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>`,
    'OEBPS/content.opf': `<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="id">urn:uuid:7b0d2c1e-5a43-4c55-9f0e-2a8d7e6b1c90</dc:identifier>
    <dc:title>The Lighthouse Keeper's Almanac</dc:title>
    <dc:creator>Mara Ellison</dc:creator>
    <dc:publisher>Tidewater Press</dc:publisher>
    <dc:language>en</dc:language>
    <dc:date>2018-10-04</dc:date>
    <dc:subject>Fiction</dc:subject>
    <meta property="dcterms:modified">2018-10-04T00:00:00Z</meta>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="c1" href="chapter1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="c1"/></spine>
</package>`,
    'OEBPS/nav.xhtml': `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Contents</title></head>
<body><nav epub:type="toc"><ol><li><a href="chapter1.xhtml">The Light</a></li></ol></nav></body></html>`,
    'OEBPS/chapter1.xhtml': `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>The Light</title></head><body>
<h1>The Light</h1>
<p>Every evening at dusk the keeper climbed the hundred and twelve steps, wound the clockwork and
trimmed the wick. Ships he would never meet passed in the dark and knew where the rocks were.</p>
<p>He kept an almanac of the tides, the weather and the birds, and in its margins, the names of the
boats that waved.</p>
</body></html>`,
  };
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(book, name)), { recursive: true });
    writeFileSync(path.join(book, name), text);
  }
  const out = path.join(dir, 'book.epub');
  run('zip', ['-X0q', out, 'mimetype'], book);
  run('zip', ['-X9qr', out, 'META-INF', 'OEBPS'], book);
  add("Books/Mara Ellison - The Lighthouse Keeper's Almanac.epub", readFileSync(out), at('2022-12-26T20:00:00'));
}
