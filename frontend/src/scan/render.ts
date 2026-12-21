import {layout, rectify} from './geometry';
import type {Page} from './pages';
import type {processImage} from './process';

export type Rendered = Omit<ReturnType<typeof processImage>, 'image'> & {
  blob: Blob;
  width: number;
  height: number;
};

export type RenderRequest = Pick<Page, 'width' | 'height' | 'original' | 'edits'> & {
  jpegQuality?: number;
};

// Each worker owns one full-resolution decode. Termination cancels even the
// synchronous pixel loops on a quick change of page, edit or dialog close.
export async function renderPage(page: RenderRequest, signal: AbortSignal): Promise<Rendered> {
  signal.throwIfAborted();
  const {original, width, height, edits, jpegQuality} = page;
  if (edits.preset === 'original' && jpegQuality == null) {
    const {toSource} = layout(rectify(page, null), 0);
    return {blob: original, width, height, rotation: 0, skew: 0, toSource};
  }
  const worker = new Worker(new URL('./process.worker.ts', import.meta.url), {type: 'module'});
  let abort: () => void;
  try {
    return await new Promise<Rendered>((resolve, reject) => {
      abort = () => reject(signal.reason);
      signal.addEventListener('abort', abort);
      const fail = () =>
        reject(new Error('Could not process this page. Try Original or a smaller capture.'));
      worker.onerror = worker.onmessageerror = fail;
      worker.onmessage = ({data}: MessageEvent<Rendered | null>) => (data ? resolve(data) : fail());
      worker.postMessage({original, width, height, edits, jpegQuality});
    });
  } finally {
    signal.removeEventListener('abort', abort!);
    worker.terminate();
  }
}
