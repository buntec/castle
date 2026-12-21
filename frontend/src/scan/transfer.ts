import {validCorners, type Corners} from './geometry';
import {thumbnail, MAX_PIXELS, type Page} from './pages';

// The key goes from screen to camera in the fragment. Castle relays only
// ciphertext. Bind each frame to its capture mode and receipt number.
export const MAX_TRANSFER = 16 * 1024 * 1024;
const nonceSize = 12;
const outlineSize = 8 * 8;

export function newSecret() {
  return Array.from(crypto.getRandomValues(new Uint8Array(32)), (n) =>
    n.toString(16).padStart(2, '0'),
  ).join('');
}

export function scanKey(secret: string) {
  const raw = Uint8Array.from(secret.match(/../g)!, (byte) => parseInt(byte, 16));
  return crypto.subtle.importKey('raw', raw, 'AES-GCM', false, ['encrypt', 'decrypt']);
}

function algorithm(iv: Uint8Array<ArrayBuffer>, epoch: number, seq: number) {
  return {name: 'AES-GCM', iv, additionalData: new TextEncoder().encode(`${epoch}/${seq}`)};
}

export async function seal(page: Page, key: CryptoKey, epoch: number, seq: number) {
  if (
    page.original.type !== 'image/jpeg' ||
    page.original.size + nonceSize + outlineSize + 16 > MAX_TRANSFER
  )
    throw new Error('Use a lower resolution and a camera browser with JPEG support.');
  const outline = new DataView(new ArrayBuffer(outlineSize));
  page.detectedCorners?.forEach(({x, y}, i) => {
    outline.setFloat64(i * 16, x);
    outline.setFloat64(i * 16 + 8, y);
  });
  const iv = crypto.getRandomValues(new Uint8Array(nonceSize));
  const data = await new Blob([outline.buffer, page.original]).arrayBuffer();
  const ciphertext = await crypto.subtle.encrypt(algorithm(iv, epoch, seq), key, data);
  const sealed = new Uint8Array(nonceSize + ciphertext.byteLength);
  sealed.set(iv);
  sealed.set(new Uint8Array(ciphertext), nonceSize);
  return sealed;
}

// WebKit canvas JPEGs can contain EXIF. The PDF embeds original JPEGs
// directly, so any orientation that changes the browser view is ambiguous,
// even a half-turn that leaves the dimensions unchanged.
function checkExif(segment: DataView) {
  if (segment.getUint32(0) !== 0x45786966 || segment.getUint16(4) !== 0) return;
  const little = segment.getUint16(6) === 0x4949;
  if ((!little && segment.getUint16(6) !== 0x4d4d) || segment.getUint16(8, little) !== 42)
    throw new Error();
  const directory = 6 + segment.getUint32(10, little);
  const count = segment.getUint16(directory, little);
  for (let n = 0; n < count; n++) {
    const entry = directory + 2 + 12 * n;
    if (segment.getUint16(entry, little) !== 0x0112) continue;
    if (
      segment.getUint16(entry + 2, little) !== 3 ||
      segment.getUint32(entry + 4, little) !== 1 ||
      segment.getUint16(entry + 8, little) !== 1
    )
      throw new Error();
  }
}

// Bound the decode before giving an incoming JPEG to the browser. Canvas
// writes baseline or progressive JPEG with three 8-bit components.
function jpegSize(view: DataView) {
  if (view.getUint16(0) !== 0xffd8) throw new Error();
  let size;
  for (let i = 2; i + 2 <= view.byteLength;) {
    const marker = view.getUint16(i);
    if (marker === 0xffda && size) return size;
    const length = view.getUint16(i + 2);
    if (length < 2 || i + length + 2 > view.byteLength || marker < 0xff00 || marker === 0xffda)
      break;
    if (marker === 0xffe1)
      checkExif(new DataView(view.buffer, view.byteOffset + i + 4, length - 2));
    if (marker === 0xffc0 || marker === 0xffc2) {
      if (size || length !== 17 || view.getUint8(i + 4) !== 8 || view.getUint8(i + 9) !== 3) break;
      const height = view.getUint16(i + 5);
      const width = view.getUint16(i + 7);
      if (!height || !width || height * width > MAX_PIXELS) break;
      size = {width, height};
    }
    i += length + 2;
  }
  throw new Error();
}

export async function unseal(data: ArrayBuffer, key: CryptoKey, epoch: number, seq: number) {
  if (data.byteLength > MAX_TRANSFER) throw new Error();
  const iv = new Uint8Array(data, 0, nonceSize);
  const bytes = await crypto.subtle.decrypt(
    algorithm(iv, epoch, seq),
    key,
    new Uint8Array(data, nonceSize),
  );
  const size = jpegSize(new DataView(bytes, outlineSize));
  const outline = new DataView(bytes, 0, outlineSize);
  const points = [0, 1, 2, 3].map((i) => ({
    x: outline.getFloat64(i * 16),
    y: outline.getFloat64(i * 16 + 8),
  })) as Corners;
  const corners = validCorners(size, points) ? points : null;
  const original = new Blob([new Uint8Array(bytes, outlineSize)], {type: 'image/jpeg'});
  return {...size, original, corners};
}

export async function receivedPage(frame: Awaited<ReturnType<typeof unseal>>): Promise<Page> {
  const {original, width, height, corners} = frame;
  const bitmap = await createImageBitmap(original);
  try {
    if (bitmap.width !== width || bitmap.height !== height) throw new Error();
    return {
      original,
      width,
      height,
      id: crypto.randomUUID(),
      thumbnail: thumbnail(bitmap, width, height),
      detectedCorners: corners,
      edits: {corners, rotation: 0, preset: 'document', brightness: 0, contrast: 0},
    };
  } finally {
    bitmap.close();
  }
}
