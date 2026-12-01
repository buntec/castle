import {useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import type {KeyboardEvent, PointerEvent as ReactPointerEvent} from 'react';
import {AspectRatio} from '@astryxdesign/core/AspectRatio';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {Overlay} from '@astryxdesign/core/Overlay';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Text} from '@astryxdesign/core/Text';
import {useTheme} from '@astryxdesign/core/theme';
import {Circle as CircleIcon, Hand, Maximize, Minus, Plus, Square} from 'lucide-react';
import type {Hit} from '../api';
import {splitPath, takenAt} from '../format';
import {distanceKm, fromWorld, loadWorld, toWorld, worldPerKm, wrapLon} from '../map/geo';
import type {Box, Circle, Country} from '../map/geo';

/** Points closer than this on screen (CSS pixels) are drawn as one cluster. */
const CELL = 44;
const MIN_ZOOM = 0;
const MAX_ZOOM = 17;
/** A press that moves less than this is a click, not a drag. */
const CLICK_SLOP = 4;
/** How long the zoom hint shows after the last plain scroll over the map. */
const HINT_MS = 1500;
/**
 * How long after a Safari pinch's last change Ctrl + wheel events count as
 * part of it. Not until its end: a pinch whose end never comes would leave
 * Ctrl + wheel dead.
 */
const PINCH_MS = 300;

/**
 * A mouse or trackpad: scrolling and a trackpad pinch zoom. Without one (a
 * touch screen) only the buttons and keys do.
 */
const FINE_POINTER = '(hover: hover) and (pointer: fine)';
const useFinePointer = () =>
  useSyncExternalStore(
    onChange => {
      const query = matchMedia(FINE_POINTER);
      query.addEventListener('change', onChange);
      return () => query.removeEventListener('change', onChange);
    },
    () => matchMedia(FINE_POINTER).matches,
  );

/**
 * Safari's pinch: a trackpad pinch on a Mac comes as these (WebKit only),
 * not as wheel events. `scale` is the pinch's size against its start.
 */
type GestureEvent = UIEvent & {scale: number; clientX?: number; clientY?: number};

/** The key that, held while scrolling, zooms the map: ⌘ on Apple devices. */
const ZOOM_KEY = (() => {
  const nav = navigator as Navigator & {userAgentData?: {platform: string}};
  // A browser that withholds the platform hint gives "": not an answer.
  const platform = nav.userAgentData?.platform || nav.platform;
  return /mac|iphone|ipad/i.test(platform) ? '⌘' : 'Ctrl';
})();

export type Area = {box: Box} | {circle: Circle};

type Tool = 'move' | 'box' | 'circle';

type Props = {
  /** Results with a location; others are ignored. */
  hits: Hit[];
  /** The areas searched (a box, a circle or both), drawn on the map. */
  areas: Area[];
  onAreaChange: (area: Area) => void;
  selected: string | null;
  onSelect: (hash: string) => void;
  /** Files at one spot that zooming cannot tell apart. */
  onPick: (hits: Hit[]) => void;
};

type View = {x: number; y: number; zoom: number};

type Point = {hit: Hit; x: number; y: number};

type Cluster = {sx: number; sy: number; points: Point[]};

type Press = {
  /** The one pointer that drags; others are ignored meanwhile. */
  pointerId: number;
  sx: number;
  sy: number;
  view: View;
  tool: Tool;
  moved: boolean;
};

const scaleOf = (zoom: number) => 256 * 2 ** zoom;

/**
 * Search results on a map: an offline world map drawn on a canvas, with the
 * files as points, clustered where they crowd. Clicking a point opens the
 * file, a cluster zooms in. With the box or circle tool a drag searches an area.
 */
export function MapView({hits, areas, onAreaChange, selected, onSelect, onPick}: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [size, setSize] = useState({width: 0, height: 0});
  const [view, setView] = useState<View>({x: 0.5, y: 0.5, zoom: 1});
  const [tool, setTool] = useState<Tool>('move');
  const [world, setWorld] = useState<Country[] | null>(null);
  const [worldError, setWorldError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Area | null>(null);
  const [hover, setHover] = useState<Cluster | null>(null);
  const press = useRef<Press | null>(null);
  const [hint, setHint] = useState(false);
  /** Hides the hint. Not the wheel effect's: that one reruns on resize. */
  const hideHint = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(hideHint.current), []);
  /** The Safari pinch under way: its scale as last applied, and when. */
  const pinch = useRef<{scale: number; at: number} | null>(null);
  const finePointer = useFinePointer();
  const {token} = useTheme();

  useEffect(() => {
    let live = true;
    loadWorld()
      .then(w => live && setWorld(w))
      .catch((e: unknown) => live && setWorldError(e instanceof Error ? e.message : String(e)));
    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (canvas == null) return;
    const observer = new ResizeObserver(() =>
      setSize({width: canvas.clientWidth, height: canvas.clientHeight}),
    );
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  const points = useMemo<Point[]>(
    () =>
      hits.flatMap(hit => {
        if (hit.lat == null || hit.lon == null) return [];
        const [x, y] = toWorld(hit.lat, hit.lon);
        return [{hit, x, y}];
      }),
    [hits],
  );

  // Keep the view inside the world vertically; it wraps around sideways.
  const clamp = useCallback(
    (v: View): View => {
      const minZoom = Math.max(MIN_ZOOM, Math.log2(Math.max(size.height, 1) / 256));
      const zoom = Math.min(MAX_ZOOM, Math.max(minZoom, v.zoom));
      const half = size.height / 2 / scaleOf(zoom);
      const y = half >= 0.5 ? 0.5 : Math.min(1 - half, Math.max(half, v.y));
      const next = {x: ((v.x % 1) + 1) % 1, y, zoom};
      // Never a view nothing can be drawn in or moved back from.
      return Object.values(next).every(Number.isFinite) ? next : {x: 0.5, y: 0.5, zoom: minZoom};
    },
    [size.height],
  );
  // A taller map has a larger smallest zoom: keep the view within the world.
  useEffect(() => setView(v => clamp(v)), [clamp]);

  const fit = useCallback(
    (ps: Point[]) => {
      if (size.width === 0 || size.height === 0 || ps.length === 0) return;
      // The world wraps: show the shortest stretch of longitudes holding
      // every point, the one around the widest gap between them.
      const xs = ps.map(p => p.x).sort((a, b) => a - b);
      let [x0, x1] = [xs[0], xs[xs.length - 1]];
      let gap = xs[0] + 1 - xs[xs.length - 1];
      for (let i = 0; i + 1 < xs.length; i++) {
        if (xs[i + 1] - xs[i] > gap) {
          gap = xs[i + 1] - xs[i];
          [x0, x1] = [xs[i + 1], xs[i] + 1];
        }
      }
      const ys = ps.map(p => p.y);
      const [y0, y1] = [Math.min(...ys), Math.max(...ys)];
      // Room for the clusters at the edges, if the map has it.
      const room = (n: number) => Math.max(n / 2, n - 2 * CELL);
      const zx = Math.log2(room(size.width) / 256 / Math.max(x1 - x0, 1e-9));
      const zy = Math.log2(room(size.height) / 256 / Math.max(y1 - y0, 1e-9));
      setView(clamp({x: (x0 + x1) / 2, y: (y0 + y1) / 2, zoom: Math.min(zx, zy, 14)}));
    },
    [size, clamp],
  );

  const toScreen = useCallback(
    (x: number, y: number, v: View = view): [number, number] => {
      const s = scaleOf(v.zoom);
      return [(x - v.x) * s + size.width / 2, (y - v.y) * s + size.height / 2];
    },
    [view, size],
  );

  const toWorldAt = useCallback(
    (sx: number, sy: number, v: View = view): [number, number] => {
      const s = scaleOf(v.zoom);
      return [v.x + (sx - size.width / 2) / s, v.y + (sy - size.height / 2) / s];
    },
    [view, size],
  );

  /** The copies of the world (x offsets) that show in the view. */
  const copies = useMemo(() => {
    const half = size.width / 2 / scaleOf(view.zoom);
    const out = [];
    for (let k = Math.floor(view.x - half); k <= Math.ceil(view.x + half); k++) out.push(k);
    return out;
  }, [view, size.width]);

  // Each point joins the first cluster that started within CELL of it, else
  // starts one. In pixels of the whole world at this zoom, not of the
  // screen, so moving the map does not regroup the points: every point of
  // each copy on screen is grouped, and only then the clusters off it dropped.
  const clusters = useMemo<Cluster[]>(() => {
    type Growing = {ax: number; ay: number; tx: number; ty: number; points: Point[]};
    const s = scaleOf(view.zoom);
    const [ox, oy] = toScreen(0, 0);
    const grid = new Map<string, Growing[]>();
    const all: Growing[] = [];
    for (const k of copies) {
      for (const p of points) {
        const [px, py] = [(p.x + k) * s, p.y * s];
        const [gx, gy] = [Math.floor(px / CELL), Math.floor(py / CELL)];
        let found: Growing | undefined;
        for (let dx = -1; dx <= 1 && found == null; dx++) {
          for (let dy = -1; dy <= 1 && found == null; dy++) {
            found = grid
              .get(`${gx + dx},${gy + dy}`)
              ?.find(c => Math.hypot(c.ax - px, c.ay - py) < CELL);
          }
        }
        // Where it is in this copy of the world: a cluster across 180° spans
        // the distance between its points, not the world.
        const q = {...p, x: p.x + k};
        if (found != null) {
          found.points.push(q);
          found.tx += px;
          found.ty += py;
        } else {
          const c = {ax: px, ay: py, tx: px, ty: py, points: [q]};
          all.push(c);
          const key = `${gx},${gy}`;
          grid.set(key, [...(grid.get(key) ?? []), c]);
        }
      }
    }
    // A cluster's points are within 2 CELL of its middle.
    const margin = 2 * CELL;
    return all
      .map(c => ({
        sx: c.tx / c.points.length + ox,
        sy: c.ty / c.points.length + oy,
        points: c.points,
      }))
      .filter(
        c =>
          c.sx >= -margin &&
          c.sy >= -margin &&
          c.sx <= size.width + margin &&
          c.sy <= size.height + margin,
      );
  }, [points, copies, toScreen, size, view.zoom]);

  // What was under the pointer is elsewhere once the map moves or the
  // results change: both make new clusters.
  useEffect(() => setHover(null), [clusters]);

  // Show new results, unless they are all on screen already (as after
  // searching an area drawn on it).
  const shownPoints = useRef<Point[] | null>(null);
  useEffect(() => {
    // No points (as while the first search runs) leave the first fit to come.
    if (size.width === 0 || points.length === 0 || shownPoints.current === points) return;
    const first = shownPoints.current == null;
    shownPoints.current = points;
    const visible = points.every(p =>
      copies.some(k => {
        const [sx, sy] = toScreen(p.x + k, p.y);
        return sx >= 0 && sy >= 0 && sx <= size.width && sy <= size.height;
      }),
    );
    if (first || !visible) fit(points);
  }, [points, size, copies, toScreen, fit]);

  // Draw.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (canvas == null || size.width === 0) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(size.width * dpr);
    canvas.height = Math.round(size.height * dpr);
    const ctx = canvas.getContext('2d');
    if (ctx == null) return;
    const s = scaleOf(view.zoom);
    const color = {
      water: token('--color-background-body'),
      land: token('--color-background-surface'),
      border: token('--color-border-emphasized'),
      label: token('--color-text-secondary'),
      // Accent on body: high contrast in light and dark themes alike.
      point: token('--color-accent'),
      onPoint: token('--color-on-accent'),
      ring: token('--color-background-body'),
      highlight: token('--color-data-categorical-blue'),
    };
    // The page's text, a little smaller: the font-size tokens are calc()
    // expressions, which a canvas font cannot take.
    const text = getComputedStyle(canvas);
    const font = (weight: string) =>
      `${weight} ${Math.round(parseFloat(text.fontSize) * 0.8)}px ${text.fontFamily}`;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = color.water;
    ctx.fillRect(0, 0, size.width, size.height);

    if (world != null) {
      for (const k of copies) {
        const [ox, oy] = toScreen(k, 0);
        ctx.setTransform(dpr * s, 0, 0, dpr * s, dpr * ox, dpr * oy);
        ctx.fillStyle = color.land;
        ctx.strokeStyle = color.border;
        ctx.lineWidth = 0.75 / s;
        for (const c of world) {
          ctx.fill(c.path);
          ctx.stroke(c.path);
        }
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      // Country names, the larger countries first, none over another.
      ctx.font = font('normal');
      ctx.fillStyle = color.label;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      const placed: [number, number, number, number][] = [];
      const ranked = world.filter(c => c.rank <= view.zoom + 2).sort((a, b) => a.rank - b.rank);
      for (const k of copies) {
        for (const c of ranked) {
          const [sx, sy] = toScreen(c.label[0] + k, c.label[1]);
          const w = ctx.measureText(c.name).width + 8;
          const r: [number, number, number, number] = [sx - w / 2, sy - 8, sx + w / 2, sy + 8];
          if (r[2] < 0 || r[0] > size.width || r[3] < 0 || r[1] > size.height) continue;
          if (placed.some(p => r[0] < p[2] && r[2] > p[0] && r[1] < p[3] && r[3] > p[1])) continue;
          placed.push(r);
          ctx.fillText(c.name, sx, sy);
        }
      }
    }

    // The areas searched, or the one being drawn. One copy of the world
    // more on the left: an area across 180° reaches into the next copy.
    ctx.fillStyle = color.highlight;
    ctx.strokeStyle = color.highlight;
    ctx.lineWidth = 2;
    for (const shown of draft != null ? [draft] : areas) {
      for (const k of [copies[0] - 1, ...copies]) {
        ctx.beginPath();
        if ('box' in shown) {
          const b = shown.box;
          const east = b.east < b.west ? b.east + 360 : b.east;
          const [x0, y0] = toWorld(b.north, b.west);
          const [x1, y1] = toWorld(b.south, east);
          const [sx0, sy0] = toScreen(x0 + k, y0);
          const [sx1, sy1] = toScreen(x1 + k, y1);
          ctx.rect(sx0, sy0, sx1 - sx0, sy1 - sy0);
        } else {
          const c = shown.circle;
          const [x, y] = toWorld(c.lat, c.lon);
          const [sx, sy] = toScreen(x + k, y);
          ctx.arc(sx, sy, Math.max(2, c.km * worldPerKm(c.lat) * s), 0, 2 * Math.PI);
        }
        ctx.globalAlpha = 0.12;
        ctx.fill();
        ctx.globalAlpha = 1;
        ctx.stroke();
      }
    }

    // The files.
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.font = font('bold');
    for (const c of clusters) {
      const n = c.points.length;
      const r = n === 1 ? 6 : Math.min(22, 10 + 3 * Math.log10(n));
      const isSelected = c.points.some(p => p.hit.hash === selected);
      const isHovered = hover === c;
      ctx.beginPath();
      ctx.arc(c.sx, c.sy, r, 0, 2 * Math.PI);
      ctx.fillStyle = color.point;
      ctx.fill();
      ctx.lineWidth = isSelected || isHovered ? 3 : 1.5;
      ctx.strokeStyle = isSelected || isHovered ? color.highlight : color.ring;
      ctx.stroke();
      if (n > 1) {
        ctx.fillStyle = color.onPoint;
        ctx.fillText(n > 9999 ? `${Math.floor(n / 1000)}k` : String(n), c.sx, c.sy);
      }
    }
  }, [world, view, size, copies, clusters, areas, draft, selected, hover, token, toScreen]);

  // Zoom with a pinch or Ctrl/⌘ + wheel, keeping the place under the
  // pointer where it is. Browsers send a trackpad pinch as a wheel event
  // with ctrlKey set; Safari sends gesture events instead. A plain wheel or
  // two-finger swipe scrolls the page, as anywhere else, and only shows how
  // to zoom. Not a React handler: those are passive and cannot keep the
  // page still.
  const zoomAt = useCallback(
    (sx: number, sy: number, to: (zoom: number) => number) => {
      // From the view as it is when React applies it: wheel events can
      // come faster than renders.
      setView(v => {
        const s = scaleOf(v.zoom);
        const wx = v.x + (sx - size.width / 2) / s;
        const wy = v.y + (sy - size.height / 2) / s;
        const next = clamp({...v, zoom: to(v.zoom)});
        const s2 = scaleOf(next.zoom);
        return clamp({
          zoom: next.zoom,
          x: wx - (sx - size.width / 2) / s2,
          y: wy - (sy - size.height / 2) / s2,
        });
      });
    },
    [size, clamp],
  );
  useEffect(() => {
    const canvas = canvasRef.current;
    if (canvas == null) return;
    const onWheel = (e: WheelEvent) => {
      // A Safari pinch zooms through its gesture events alone. A plain
      // scroll still scrolls the page, should a gesture never end.
      const p = pinch.current;
      if (p != null && e.ctrlKey && performance.now() - p.at < PINCH_MS) {
        e.preventDefault();
        return;
      }
      if (!e.ctrlKey && !e.metaKey) {
        setHint(true);
        clearTimeout(hideHint.current);
        hideHint.current = setTimeout(() => setHint(false), HINT_MS);
        return;
      }
      clearTimeout(hideHint.current);
      setHint(false);
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      // In pixels, lines or pages.
      const step =
        e.deltaMode === 2 ? e.deltaY : e.deltaMode === 1 ? e.deltaY * 0.05 : e.deltaY * 0.002;
      zoomAt(e.clientX - rect.left, e.clientY - rect.top, z => z - step);
    };
    // Safari sends a touch pinch on an iPhone or iPad as gesture events
    // too. Touch stays as it is: only with a mouse or trackpad.
    const onGestureStart = (e: Event) => {
      if (!matchMedia(FINE_POINTER).matches) return;
      e.preventDefault();
      clearTimeout(hideHint.current);
      setHint(false);
      pinch.current = {scale: (e as GestureEvent).scale, at: performance.now()};
    };
    const onGestureChange = (e: Event) => {
      if (pinch.current == null) return;
      const last = pinch.current.scale;
      // Else Safari zooms the page.
      e.preventDefault();
      const g = e as GestureEvent;
      if (!(g.scale > 0) || !(last > 0)) return;
      pinch.current = {scale: g.scale, at: performance.now()};
      const rect = canvas.getBoundingClientRect();
      const sx = g.clientX != null ? g.clientX - rect.left : rect.width / 2;
      const sy = g.clientY != null ? g.clientY - rect.top : rect.height / 2;
      zoomAt(sx, sy, z => z + Math.log2(g.scale / last));
    };
    const onGestureEnd = (e: Event) => {
      if (pinch.current == null) return;
      e.preventDefault();
      pinch.current = null;
    };
    canvas.addEventListener('wheel', onWheel, {passive: false});
    canvas.addEventListener('gesturestart', onGestureStart);
    canvas.addEventListener('gesturechange', onGestureChange);
    canvas.addEventListener('gestureend', onGestureEnd);
    return () => {
      canvas.removeEventListener('wheel', onWheel);
      canvas.removeEventListener('gesturestart', onGestureStart);
      canvas.removeEventListener('gesturechange', onGestureChange);
      canvas.removeEventListener('gestureend', onGestureEnd);
    };
  }, [zoomAt]);

  const clusterAt = (sx: number, sy: number): Cluster | null => {
    let best: Cluster | null = null;
    let bestD = Infinity;
    for (const c of clusters) {
      const d = Math.hypot(c.sx - sx, c.sy - sy);
      const r = c.points.length === 1 ? 10 : 24;
      if (d <= r && d < bestD) {
        best = c;
        bestD = d;
      }
    }
    return best;
  };

  const local = (e: ReactPointerEvent<HTMLCanvasElement>): [number, number] => {
    const rect = e.currentTarget.getBoundingClientRect();
    return [e.clientX - rect.left, e.clientY - rect.top];
  };

  /** The area dragged out from the press to (sx, sy). */
  const dragged = (p: Press, sx: number, sy: number): Area => {
    const [ax, ay] = toWorldAt(p.sx, p.sy, p.view);
    const [bx, by] = toWorldAt(sx, sy, p.view);
    if (p.tool === 'circle') {
      const c = fromWorld(ax, ay);
      const e = fromWorld(bx, by);
      const lon = wrapLon(c.lon);
      return {
        circle: {lat: c.lat, lon, km: Math.max(0.01, distanceKm(c.lat, c.lon, e.lat, e.lon))},
      };
    }
    const nw = fromWorld(Math.min(ax, bx), Math.max(0, Math.min(ay, by)));
    const se = fromWorld(Math.max(ax, bx), Math.min(1, Math.max(ay, by)));
    // A box wider than the world is every longitude. So is one within
    // rounding (boxParam) of it, whose west and east would become one meridian.
    const whole = se.lon - nw.lon >= 360 - 1e-4;
    return {
      box: {
        south: se.lat,
        north: nw.lat,
        west: whole ? -180 : wrapLon(nw.lon),
        east: whole ? 180 : wrapLon(se.lon),
      },
    };
  };

  const onPointerDown = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0 || press.current != null) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const [sx, sy] = local(e);
    press.current = {pointerId: e.pointerId, sx, sy, view, tool, moved: false};
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const [sx, sy] = local(e);
    const p = press.current;
    if (p != null && p.pointerId !== e.pointerId) return;
    if (p == null) {
      const c = clusterAt(sx, sy);
      setHover(c);
      e.currentTarget.style.cursor = c != null ? 'pointer' : tool === 'move' ? 'grab' : 'crosshair';
      return;
    }
    if (!p.moved && Math.hypot(sx - p.sx, sy - p.sy) < CLICK_SLOP) return;
    p.moved = true;
    if (p.tool === 'move') {
      const s = scaleOf(p.view.zoom);
      setView(clamp({...p.view, x: p.view.x - (sx - p.sx) / s, y: p.view.y - (sy - p.sy) / s}));
    } else {
      setDraft(dragged(p, sx, sy));
    }
  };

  const onPointerUp = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const p = press.current;
    if (p == null || p.pointerId !== e.pointerId) return;
    press.current = null;
    const [sx, sy] = local(e);
    if (p.moved) {
      if (p.tool !== 'move') {
        setDraft(null);
        onAreaChange(dragged(p, sx, sy));
      }
      return;
    }
    const c = clusterAt(sx, sy);
    if (c == null) return;
    if (c.points.length === 1) {
      onSelect(c.points[0].hit.hash);
      return;
    }
    // Zoom in on the cluster, or list it if zooming cannot split it.
    const xs = c.points.map(q => q.x);
    const ys = c.points.map(q => q.y);
    const spread = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys));
    if (spread * scaleOf(MAX_ZOOM) < CELL || view.zoom >= MAX_ZOOM - 0.01) {
      onPick(c.points.map(q => q.hit));
    } else {
      zoomAt(c.sx, c.sy, z =>
        Math.max(z + 2, Math.min(MAX_ZOOM, Math.log2((CELL * 4) / 256 / spread))),
      );
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLCanvasElement>) => {
    const s = scaleOf(view.zoom);
    const pan: Record<string, [number, number]> = {
      ArrowLeft: [-1, 0],
      ArrowRight: [1, 0],
      ArrowUp: [0, -1],
      ArrowDown: [0, 1],
    };
    if (e.key in pan) {
      const [dx, dy] = pan[e.key];
      setView(clamp({...view, x: view.x + (dx * 100) / s, y: view.y + (dy * 100) / s}));
    } else if (e.key === '+' || e.key === '=') {
      setView(clamp({...view, zoom: view.zoom + 1}));
    } else if (e.key === '-') {
      setView(clamp({...view, zoom: view.zoom - 1}));
    } else {
      return;
    }
    e.preventDefault();
  };

  const hoverText = (() => {
    if (hover == null) return null;
    if (hover.points.length > 1) return `${hover.points.length} files here`;
    const hit = hover.points[0].hit;
    const [name] = splitPath(hit.paths[0] ?? hit.hash);
    return hit.taken_at != null ? `${name} · ${takenAt(hit.taken_at)}` : name;
  })();

  return (
    <VStack gap={2}>
      {worldError != null && (
        <Banner status="warning" title="The world map did not load" description={worldError} />
      )}
      <HStack gap={2} vAlign="center" wrap="wrap">
        <SegmentedControl
          label="Map tool"
          size="sm"
          value={tool}
          onChange={v => setTool(v as Tool)}>
          <SegmentedControlItem value="move" label="Move" icon={<Icon icon={Hand} size="sm" />} />
          <SegmentedControlItem
            value="box"
            label="Search a box"
            icon={<Icon icon={Square} size="sm" />}
          />
          <SegmentedControlItem
            value="circle"
            label="Search a circle"
            icon={<Icon icon={CircleIcon} size="sm" />}
          />
        </SegmentedControl>
        <StackItem size="fill">
          <Text type="supporting" color="secondary" maxLines={1}>
            {hoverText ??
              (tool === 'move'
                ? finePointer
                  ? `Drag to move, ${ZOOM_KEY} + scroll or pinch to zoom. Click a point to open it.`
                  : 'Drag to move, + and − to zoom. Click a point to open it.'
                : tool === 'box'
                  ? 'Drag a box to search in it.'
                  : 'Drag from the middle of a circle to search in it.')}
          </Text>
        </StackItem>
        <Button
          label="Zoom in"
          tooltip="Zoom in"
          isIconOnly
          icon={<Icon icon={Plus} size="sm" />}
          variant="ghost"
          size="sm"
          onClick={() => zoomAt(size.width / 2, size.height / 2, z => z + 1)}
        />
        <Button
          label="Zoom out"
          tooltip="Zoom out"
          isIconOnly
          icon={<Icon icon={Minus} size="sm" />}
          variant="ghost"
          size="sm"
          onClick={() => zoomAt(size.width / 2, size.height / 2, z => z - 1)}
        />
        <Button
          label="Show all results"
          tooltip="Show all results"
          isIconOnly
          icon={<Icon icon={Maximize} size="sm" />}
          variant="ghost"
          size="sm"
          isDisabled={points.length === 0}
          onClick={() => fit(points)}
        />
      </HStack>
      {/* The hint after a plain scroll over the map. The theme lets the
          pointer through it to the map (src/themes/castle). */}
      <Overlay
        isOpen={hint}
        align="center"
        content={
          <Text type="large" weight="semibold">
            Pinch or hold {ZOOM_KEY} to zoom
          </Text>
        }>
        {/* Stretched to the box (fit): its pixels follow its size, never the reverse. */}
        <AspectRatio ratio={2} fit="cover">
          <canvas
            ref={canvasRef}
            tabIndex={0}
            role="application"
            aria-label={
              finePointer
                ? `Map of the results. Arrow keys move it, plus and minus zoom; so do ${ZOOM_KEY} + scroll and a pinch on a trackpad.`
                : 'Map of the results. Arrow keys move it, plus and minus zoom.'
            }
            // A drag on a touch screen moves the map, not the page. No prop
            // or token says this.
            style={{touchAction: 'none'}}
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerCancel={e => {
              if (press.current?.pointerId !== e.pointerId) return;
              press.current = null;
              setDraft(null);
            }}
            onPointerLeave={() => press.current == null && setHover(null)}
            onKeyDown={onKeyDown}
          />
        </AspectRatio>
      </Overlay>
    </VStack>
  );
}
