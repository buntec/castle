import {rectify, type Size} from './geometry';
import type {Page} from './pages';
import {placement, type EncodedPage, type Paper} from './pdf';

export type Fit = 'page' | 'width';

// A page of the PDF as the preview shows it. No image until it is encoded.
export type Sheet = {image?: EncodedPage; size: Size};

// Pages keep their size while Quality encodes them again, so the preview
// stays where it is. The first time, the crop gives a close guess.
export function sheets(pages: Page[], images: EncodedPage[], previous: Size[]): Sheet[] {
  return pages.map((page, i) => ({
    image: images[i],
    size: images[i] ?? previous[i] ?? expectedSize(page),
  }));
}

function expectedSize({width, height, edits}: Page): Size {
  if (edits.preset === 'original') return {width, height};
  let size: Size = {width, height};
  try {
    size = rectify(size, edits.corners);
  } catch {
    // Encoding reports unusable corners.
  }
  return edits.rotation % 180
    ? {width: size.height, height: size.width}
    : {width: size.width, height: size.height};
}

// The page box and its image as in the PDF, relative to the box.
export function sheetLayout(size: Size, paper: Paper) {
  const {w, h, x, y, left, bottom} = placement(size, paper);
  const percent = (part: number, whole: number) => `${(part / whole) * 100}%`;
  return {
    aspect: w / h,
    image: {
      width: percent(x, w),
      height: percent(y, h),
      left: percent(left, w),
      bottom: percent(bottom, h),
    },
  };
}

export type Box = {top: number; height: number};
// How far the page being read is scrolled past the top, in page heights.
export type Place = {page: number; offset: number};

// The page in the middle of the view. Between two pages, the one after.
export function placeAt(
  boxes: Box[],
  scrollTop: number,
  viewHeight: number,
  margin: number,
): Place {
  const middle = scrollTop + viewHeight / 2;
  const next = boxes.findIndex(({top, height}) => top + height >= middle);
  const page = next < 0 ? boxes.length - 1 : next;
  const box = boxes[page];
  return {page, offset: box?.height ? (scrollTop + margin - box.top) / box.height : 0};
}

export function scrollTo(boxes: Box[], {page, offset}: Place, margin: number) {
  const box = boxes[Math.min(page, boxes.length - 1)];
  return box ? Math.max(0, box.top + offset * box.height - margin) : 0;
}
