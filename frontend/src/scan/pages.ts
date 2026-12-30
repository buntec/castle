export const MAX_PIXELS = 16_000_000;
export const MAX_PAGES = 100;
export const MAX_ORIGINAL_BYTES = 128 * 1024 * 1024;

// Coordinates refer to the unmirrored original, in pixels from its top left.
export type Point = {x: number; y: number};
export type Edits = {
  corners: [Point, Point, Point, Point] | null; // clockwise from top left
  autoRotate?: boolean; // Defaults on. Manual rotation is absolute.
  deskew?: boolean;
  rotation: 0 | 90 | 180 | 270;
  preset: 'original' | 'colour' | 'document' | 'grayscale' | 'bw';
  brightness: number;
  contrast: number;
};

export type Page = {
  id: string;
  original: Blob;
  width: number;
  height: number;
  thumbnail: string;
  detectedCorners?: Edits['corners'];
  edits: Edits;
};

export function insertionLimit(pages: Page[], bytes = 1) {
  if (pages.length >= MAX_PAGES) return `${MAX_PAGES}-page limit reached. Save to make room.`;
  const total = pages.reduce((sum, p) => sum + p.original.size, bytes);
  if (total > MAX_ORIGINAL_BYTES)
    return '128 MiB limit reached. Save to make room or try a lower resolution.';
  return null;
}

export function insertPage<T extends Page>(pages: T[], page: T, index = pages.length): T[] {
  const limit = insertionLimit(pages, page.original.size);
  if (limit) throw new Error(limit);
  return [...pages.slice(0, index), page, ...pages.slice(index)];
}

export async function capture(
  video: HTMLVideoElement,
  // Null keeps an uncropped manual shot. False rejects an automatic shot.
  locate?: (canvas: HTMLCanvasElement) => Edits['corners'] | false,
): Promise<Page | null> {
  const {videoWidth: width, videoHeight: height} = video;
  if (!width || !height || video.readyState < 2) throw new Error('Waiting for camera. Try again.');
  if (width * height > MAX_PIXELS) throw new Error('Choose a lower resolution.');
  const canvas = video.ownerDocument.createElement('canvas');
  try {
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext('2d');
    if (!context) throw new Error();
    // CSS mirroring only affects the preview. Snapshot once for both encodings.
    context.drawImage(video, 0, 0);
    const corners = locate?.(canvas) ?? null;
    if (corners === false) return null;
    const preview = thumbnail(canvas, width, height, video.ownerDocument);
    const original = await new Promise<Blob | null>((resolve) =>
      canvas.toBlob(resolve, 'image/jpeg', 0.98),
    );
    if (!original?.size) throw new Error();
    return {
      id: crypto.randomUUID(),
      original,
      width,
      height,
      thumbnail: preview,
      detectedCorners: corners,
      edits: {corners, rotation: 0, preset: 'document', brightness: 0, contrast: 0},
    };
  } catch {
    throw new Error('Capture failed. Try a lower resolution.');
  } finally {
    canvas.width = canvas.height = 0;
  }
}

export function thumbnail(
  source: CanvasImageSource,
  width: number,
  height: number,
  doc = document,
) {
  const thumb = doc.createElement('canvas');
  const scale = 160 / Math.max(width, height);
  thumb.width = Math.max(1, Math.round(width * scale));
  thumb.height = Math.max(1, Math.round(height * scale));
  thumb.getContext('2d')!.drawImage(source, 0, 0, thumb.width, thumb.height);
  const thumbnail = thumb.toDataURL('image/jpeg', 0.8);
  if (thumbnail === 'data:,') throw new Error();
  return thumbnail;
}
