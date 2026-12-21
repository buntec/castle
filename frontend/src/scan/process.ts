import {enhance} from './enhance';
import {layout, rectify, warp, type Raster} from './geometry';
import {orientation} from './orientation';
import type {Edits} from './pages';

export function processImage(source: Raster, edits: Edits) {
  const original = edits.preset === 'original';
  const page = rectify(source, original ? null : edits.corners);
  const auto = edits.autoRotate ?? edits.rotation === 0;
  const deskew = edits.deskew ?? true;
  const detected =
    !original && (auto || deskew)
      ? orientation(warp(source, layout(page, 0, 1200)))
      : {rotation: 0 as const, skew: 0};
  const rotation = original ? 0 : auto ? detected.rotation : edits.rotation;
  const skew = deskew ? detected.skew : 0;
  const target = layout(page, rotation + skew);
  const image = original ? source : warp(source, target);
  enhance(image, edits);
  return {image, rotation, skew, toSource: target.toSource};
}
