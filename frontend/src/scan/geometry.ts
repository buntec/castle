import {MAX_PIXELS, type Edits, type Point} from './pages';

export type Size = {width: number; height: number};
export type Corners = NonNullable<Edits['corners']>;
// Row-major homogeneous coordinates. Use pixel edges throughout, including
// the outer edges at width and height. Only sampling needs a half-pixel offset.
type Matrix = [number, number, number, number, number, number, number, number, number];

export function frame({width, height}: Size): Corners {
  return [
    {x: 0, y: 0},
    {x: width, y: 0},
    {x: width, y: height},
    {x: 0, y: height},
  ];
}

export function validCorners({width, height}: Size, corners: Corners) {
  return corners.every(({x, y}, i) => {
    const b = corners[(i + 1) % 4];
    const c = corners[(i + 2) % 4];
    // Reject crossings, concave crops and near-collinear vertices.
    const cross = (b.x - x) * (c.y - y) - (b.y - y) * (c.x - x);
    return (
      x >= 0 &&
      x <= width &&
      y >= 0 &&
      y <= height &&
      cross >= 2 * Math.hypot(c.x - x, c.y - y) &&
      cross > 0
    );
  });
}

// Detection and pointer coordinates can fall just beyond a pixel edge.
export function clampPoint({width, height}: Size, {x, y}: Point): Point {
  return {x: Math.max(0, Math.min(width, x)), y: Math.max(0, Math.min(height, y))};
}

export function boundedCorners(source: Size, corners: Edits['corners']): Corners {
  return corners ? (corners.map((point) => clampPoint(source, point)) as Corners) : frame(source);
}

export function editableCorners(source: Size, corners: Edits['corners']) {
  const bounded = boundedCorners(source, corners);
  return validCorners(source, bounded) ? bounded : frame(source);
}

export function contain(source: Size, view: Size, mirror = false): Matrix {
  const s = Math.min(view.width / source.width, view.height / source.height);
  const x = mirror ? -s : s;
  return [
    x,
    0,
    (view.width - x * source.width) / 2,
    0,
    s,
    (view.height - s * source.height) / 2,
    0,
    0,
    1,
  ];
}

export function project(m: Matrix, {x, y}: Point): Point {
  const w = m[6] * x + m[7] * y + m[8];
  return {x: (m[0] * x + m[1] * y + m[2]) / w, y: (m[3] * x + m[4] * y + m[5]) / w};
}

export function inverse([a, b, c, d, e, f, g, h, i]: Matrix): Matrix {
  // The common determinant cancels in the perspective divide.
  return [
    e * i - f * h,
    c * h - b * i,
    b * f - c * e,
    f * g - d * i,
    a * i - c * g,
    c * d - a * f,
    d * h - e * g,
    b * g - a * h,
    a * e - b * d,
  ];
}

function compose(a: Matrix, b: Matrix): Matrix {
  return a.map((_, i) => {
    const row = i - (i % 3);
    const col = i % 3;
    return a[row] * b[col] + a[row + 1] * b[col + 3] + a[row + 2] * b[col + 6];
  }) as Matrix;
}

function distance(a: Point, b: Point) {
  return Math.hypot(a.x - b.x, a.y - b.y);
}

// Map the rectified page to its four source corners. Solve for the two
// perspective coefficients by imposing the bottom right corner last.
export function rectify(source: Size, corners: Edits['corners']) {
  const bounded = boundedCorners(source, corners);
  if (corners && !validCorners(source, bounded)) throw new Error('Adjust the page corners.');
  const [a, b, c, d] = bounded;
  const width = Math.round(Math.max(distance(a, b), distance(d, c)));
  const height = Math.round(Math.max(distance(a, d), distance(b, c)));
  const bx = b.x - c.x,
    by = b.y - c.y,
    dx = d.x - c.x,
    dy = d.y - c.y;
  const x = a.x - b.x + c.x - d.x,
    y = a.y - b.y + c.y - d.y;
  const det = bx * dy - dx * by;
  const g = (x * dy - y * dx) / det,
    h = (y * bx - x * by) / det;
  const toSource: Matrix = [
    (b.x * (1 + g) - a.x) / width,
    (d.x * (1 + h) - a.x) / height,
    a.x,
    (b.y * (1 + g) - a.y) / width,
    (d.y * (1 + h) - a.y) / height,
    a.y,
    g / width,
    h / height,
    1,
  ];
  return {width, height, toSource};
}

// Expand the output to keep all four corners after deskew. Compose once so
// the final image is sampled directly from the capture, even for tilted pages.
export function layout(page: ReturnType<typeof rectify>, degrees: number, maxSide = Infinity) {
  const angle = (degrees * Math.PI) / 180;
  const c = Math.cos(angle),
    s = Math.sin(angle);
  const w = Math.ceil(Math.abs(c) * page.width + Math.abs(s) * page.height - 1e-8);
  const h = Math.ceil(Math.abs(s) * page.width + Math.abs(c) * page.height - 1e-8);
  const scale = Math.min(1, maxSide / Math.max(w, h), Math.sqrt(MAX_PIXELS / (w * h)));
  const width = Math.max(1, Math.floor(w * scale)),
    height = Math.max(1, Math.floor(h * scale));
  const sx = w / width,
    sy = h / height;
  const toPage: Matrix = [
    c * sx,
    s * sy,
    (page.width - c * w - s * h) / 2,
    -s * sx,
    c * sy,
    (page.height + s * w - c * h) / 2,
    0,
    0,
    1,
  ];
  return {width, height, toSource: compose(page.toSource, toPage), toPage, page};
}

export type Raster = Size & {data: Uint8ClampedArray<ArrayBuffer>};

export function warp(source: Raster, target: ReturnType<typeof layout>): Raster {
  const {width, height, toSource: m, toPage: p, page} = target;
  const data = new Uint8ClampedArray(width * height * 4);
  const stride = source.width * 4;
  for (let row = 0; row < height; row++) {
    const y = row + 0.5;
    for (let col = 0; col < width; col++) {
      const x = col + 0.5;
      const out = (row * width + col) * 4;
      const u = p[0] * x + p[1] * y + p[2],
        v = p[3] * x + p[4] * y + p[5];
      if (u < 0 || u >= page.width || v < 0 || v >= page.height) {
        // Transparent white marks deskew padding until paper estimation.
        data.fill(255, out, out + 3);
        continue;
      }
      const z = m[6] * x + m[7] * y + m[8];
      const px = Math.min(source.width - 1, Math.max(0, (m[0] * x + m[1] * y + m[2]) / z - 0.5));
      const py = Math.min(source.height - 1, Math.max(0, (m[3] * x + m[4] * y + m[5]) / z - 0.5));
      const ix = Math.floor(px),
        iy = Math.floor(py);
      const fx = px - ix,
        fy = py - iy;
      const a = iy * stride + ix * 4;
      const b = ix + 1 < source.width ? a + 4 : a;
      const next = iy + 1 < source.height ? stride : 0;
      const src = source.data;
      for (let k = 0; k < 3; k++) {
        data[out + k] =
          (1 - fy) * ((1 - fx) * src[a + k] + fx * src[b + k]) +
          fy * ((1 - fx) * src[a + next + k] + fx * src[b + next + k]);
      }
      data[out + 3] = 255;
    }
  }
  return {width, height, data};
}
