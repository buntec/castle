import {MAX_PIXELS} from './pages';
import {processImage} from './process';
import type {RenderRequest} from './render';

async function render({width, height, original, edits, jpegQuality}: RenderRequest) {
  if (width * height > MAX_PIXELS) throw new Error();
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext('2d', {willReadFrequently: true})!;
  const bitmap = await createImageBitmap(original);
  try {
    if (bitmap.width !== width || bitmap.height !== height) throw new Error();
    ctx.drawImage(bitmap, 0, 0);
  } finally {
    bitmap.close();
  }
  const source = ctx.getImageData(0, 0, width, height);
  canvas.width = canvas.height = 0;
  const {image, ...geometry} = processImage(source, edits);
  canvas.width = image.width;
  canvas.height = image.height;
  ctx.putImageData(new ImageData(image.data, image.width, image.height), 0, 0);
  const blob = await canvas.convertToBlob(
    jpegQuality == null ? undefined : {type: 'image/jpeg', quality: jpegQuality},
  );
  return {...geometry, blob, width: image.width, height: image.height};
}

self.onmessage = ({data}: MessageEvent<RenderRequest>) => {
  render(data).then(
    (result) => self.postMessage(result),
    () => self.postMessage(null),
  );
};
