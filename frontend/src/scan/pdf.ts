import type {Page} from './pages';
import {renderPage} from './render';

export const papers = ['Auto', 'A4', 'Letter', 'Legal'] as const;
export type Paper = (typeof papers)[number];
export const qualities = {High: 0.94, Balanced: 0.85, Compact: 0.7};
export type Quality = keyof typeof qualities;

export type EncodedPage = {width: number; height: number; blob: Blob};

// PDF points. Auto follows each image's aspect ratio with an A4 long edge.
// Fixed sizes turn with the page and centre the entire image without clipping.
export function placement({width, height}: Pick<EncodedPage, 'width' | 'height'>, paper: Paper) {
  const long = (297 * 72) / 25.4;
  const aspect = Math.min(width, height) / Math.max(width, height);
  const [shortSide, longSide] = {
    Auto: [long * aspect, long],
    A4: [(210 * 72) / 25.4, long],
    Letter: [612, 792],
    Legal: [612, 1008],
  }[paper];
  const [w, h] = width > height ? [longSide, shortSide] : [shortSide, longSide];
  const scale = Math.min(w / width, h / height);
  const x = width * scale;
  const y = height * scale;
  return {w, h, x, y, left: (w - x) / 2, bottom: (h - y) / 2};
}

// One JPEG XObject and one drawing command per page. Only numbers enter
// the ASCII syntax. Blobs stay binary throughout, including final assembly.
// No timestamp or filename in the bytes, so retrying gives the same content.
export function pdf(images: EncodedPage[], paper: Paper) {
  const parts: BlobPart[] = [];
  const offsets = [0];
  let size = 0;
  function append(part: string | Blob) {
    parts.push(part);
    size += typeof part === 'string' ? part.length : part.size;
  }
  function object(body: string, stream?: string | Blob) {
    offsets.push(size);
    append(`${offsets.length - 1} 0 obj\n<< ${body}`);
    if (stream != null) {
      const length = typeof stream === 'string' ? stream.length : stream.size;
      append(` /Length ${length} >>\nstream\n`);
      append(stream);
      append('\nendstream');
    } else append(' >>');
    append('\nendobj\n');
  }
  append('%PDF-1.4\n');
  append(new Blob([new Uint8Array([37, 255, 255, 255, 255, 10])]));
  object('/Type /Catalog /Pages 2 0 R');
  const kids = images.map((_, i) => `${3 + i * 3} 0 R`).join(' ');
  object(`/Type /Pages /Count ${images.length} /Kids [${kids}]`);
  for (const image of images) {
    const {blob, width, height} = image;
    const {w, h, x, y, left, bottom} = placement(image, paper);
    const page = offsets.length;
    object(
      `/Type /Page /Parent 2 0 R /MediaBox [0 0 ${w.toFixed(4)} ${h.toFixed(4)}] ` +
        `/Resources << /XObject << /Im ${page + 1} 0 R >> >> /Contents ${page + 2} 0 R`,
    );
    object(
      `/Type /XObject /Subtype /Image /Width ${width} /Height ${height} ` +
        '/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode',
      blob,
    );
    const matrix = [x, 0, 0, y, left, bottom].map((n) => n.toFixed(4)).join(' ');
    object('', `q ${matrix} cm /Im Do Q`);
  }
  const xref = size;
  append(`xref\n0 ${offsets.length}\n0000000000 65535 f \n`);
  for (const offset of offsets.slice(1)) append(`${String(offset).padStart(10, '0')} 00000 n \n`);
  append(`trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`);
  return new Blob(parts, {type: 'application/pdf'});
}

export async function encodePages(
  pages: Page[],
  quality: Quality,
  signal: AbortSignal,
  progress: (page: number) => void,
  render = renderPage,
) {
  const images: EncodedPage[] = [];
  let size = 0;
  for (const [i, page] of pages.entries()) {
    progress(i + 1);
    // Keep Original usable even if the processing worker failed. At High,
    // browser JPEGs can be embedded without a second lossy encode.
    const direct =
      page.edits.preset === 'original' && page.original.type === 'image/jpeg' && quality === 'High';
    const image = await render(
      {...page, jpegQuality: direct ? undefined : qualities[quality]},
      signal,
    );
    signal.throwIfAborted();
    if (image.blob.type !== 'image/jpeg' || !image.blob.size)
      throw new Error('Could not encode a JPEG for the PDF.');
    size += image.blob.size;
    if (size > 128 * 1024 * 1024)
      throw new Error('PDF images exceed 128 MiB. Lower the quality or save fewer pages.');
    images.push(image);
  }
  return images;
}
