/**
 * Paints a made-up photo on a canvas and returns it as a JPEG data URL. Runs
 * in the browser (`page.evaluate(paint, …)`), so it is one self-contained
 * function: no imports, no helpers outside it.
 */
export type Scene = 'coast' | 'rooftops' | 'mountains' | 'aurora' | 'blossom' | 'pagoda' | 'skyline' | 'lake';

export function paint({ scene, seed, width, height }: { scene: Scene; seed: number; width: number; height: number }) {
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const c = canvas.getContext('2d')!;
  const W = width;
  const H = height;

  // mulberry32: the same seed paints the same photo.
  let s = seed >>> 0;
  const rnd = () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const range = (a: number, b: number) => a + rnd() * (b - a);
  const pick = <T,>(xs: T[]) => xs[Math.floor(rnd() * xs.length)];

  const sky = (stops: [number, string][], top = 0, bottom = H) => {
    const g = c.createLinearGradient(0, top, 0, bottom);
    for (const [at, color] of stops) g.addColorStop(at, color);
    c.fillStyle = g;
    c.fillRect(0, top, W, bottom - top);
  };
  const glow = (x: number, y: number, r: number, color: string, alpha = 1) => {
    const g = c.createRadialGradient(x, y, 0, x, y, r);
    g.addColorStop(0, color);
    g.addColorStop(1, 'transparent');
    c.globalAlpha = alpha;
    c.fillStyle = g;
    c.fillRect(x - r, y - r, 2 * r, 2 * r);
    c.globalAlpha = 1;
  };
  // A ridge line by midpoint displacement, from x=0 to x=W.
  const ridgeLine = (base: number, amp: number, rough: number) => {
    const n = 129;
    const ys = new Array(n).fill(0);
    ys[0] = base + range(-amp, amp) * 0.5;
    ys[n - 1] = base + range(-amp, amp) * 0.5;
    let step = n - 1;
    let a = amp;
    while (step > 1) {
      const half = step / 2;
      for (let i = half; i < n; i += step) ys[i] = (ys[i - half] + ys[i + half]) / 2 + range(-a, a);
      step = half;
      a *= rough;
    }
    return ys.map((y, i) => [(i / (n - 1)) * W, y] as [number, number]);
  };
  const fillBelow = (pts: [number, number][], fill: string | CanvasGradient, bottom = H) => {
    c.beginPath();
    c.moveTo(0, bottom);
    for (const [x, y] of pts) c.lineTo(x, y);
    c.lineTo(W, bottom);
    c.closePath();
    c.fillStyle = fill;
    c.fill();
  };
  const ridge = (base: number, amp: number, rough: number, fill: string, bottom = H) => {
    const pts = ridgeLine(base, amp, rough);
    fillBelow(pts, fill, bottom);
    return pts;
  };
  // Mirror everything above `y` into the water below it, darkened, with ripples.
  const reflect = (y: number, tint: string, alpha = 0.55) => {
    const copy = document.createElement('canvas');
    copy.width = W;
    copy.height = H;
    copy.getContext('2d')!.drawImage(canvas, 0, 0);
    c.save();
    c.beginPath();
    c.rect(0, y, W, H - y);
    c.clip();
    c.fillStyle = tint;
    c.fillRect(0, y, W, H - y);
    c.globalAlpha = alpha;
    for (let row = y; row < H; row += 2) {
      const src = 2 * y - row;
      if (src < 0) break;
      const dx = Math.sin(row * 0.35 + seed) * (1 + (row - y) * 0.02);
      c.drawImage(copy, 0, src, W, 2, dx, row, W, 2);
    }
    c.globalAlpha = 0.08;
    c.strokeStyle = '#fff';
    for (let i = 0; i < 90; i++) {
      const ry = range(y + 4, H);
      const rx = range(-W * 0.1, W);
      c.lineWidth = range(0.5, 1.5);
      c.beginPath();
      c.moveTo(rx, ry);
      c.lineTo(rx + range(20, W * 0.2), ry);
      c.stroke();
    }
    c.restore();
  };
  const clouds = (count: number, yMax: number, color: string, alpha: number) => {
    for (let i = 0; i < count; i++) {
      const cx = range(-0.1, 1.1) * W;
      const cy = range(0.05, 1) * yMax;
      const w = range(0.15, 0.35) * W;
      c.save();
      c.globalAlpha = alpha;
      c.filter = `blur(${Math.round(W / 120)}px)`;
      c.fillStyle = color;
      for (let j = 0; j < 9; j++) {
        c.beginPath();
        c.ellipse(cx + range(-w / 2, w / 2), cy + range(-w / 14, w / 14), range(w / 8, w / 4), range(w / 20, w / 10), 0, 0, 2 * Math.PI);
        c.fill();
      }
      c.restore();
    }
  };
  const stars = (count: number, yMax: number) => {
    for (let i = 0; i < count; i++) {
      c.globalAlpha = range(0.2, 0.9);
      c.fillStyle = '#fff';
      const r = rnd() < 0.95 ? range(0.4, 1.1) : range(1.2, 2);
      c.beginPath();
      c.arc(range(0, W), range(0, yMax), r, 0, 2 * Math.PI);
      c.fill();
    }
    c.globalAlpha = 1;
  };
  const grain = (amount: number) => {
    const img = c.getImageData(0, 0, W, H);
    const d = img.data;
    for (let i = 0; i < d.length; i += 4) {
      const n = (rnd() - 0.5) * amount;
      d[i] += n;
      d[i + 1] += n;
      d[i + 2] += n;
    }
    c.putImageData(img, 0, 0);
  };
  const vignette = (strength: number) => {
    const g = c.createRadialGradient(W / 2, H / 2, Math.min(W, H) * 0.35, W / 2, H / 2, Math.max(W, H) * 0.75);
    g.addColorStop(0, 'rgba(0,0,0,0)');
    g.addColorStop(1, `rgba(0,0,0,${strength})`);
    c.fillStyle = g;
    c.fillRect(0, 0, W, H);
  };

  const horizon = H * range(0.55, 0.66);

  if (scene === 'coast') {
    const warm = pick([
      ['#1d2b53', '#7e3f6e', '#e7765a', '#ffc779'],
      ['#2a3f7a', '#5b6fb0', '#f29e6b', '#ffe0a3'],
      ['#3a6ea5', '#79a7d3', '#c9dcec', '#f6e6c8'],
    ]);
    sky([[0, warm[0]], [0.45, warm[1]], [0.85, warm[2]], [1, warm[3]]], 0, horizon);
    const sunX = range(0.3, 0.7) * W;
    glow(sunX, horizon - H * 0.04, H * 0.5, warm[3], 0.7);
    c.fillStyle = '#fff6dc';
    c.beginPath();
    c.arc(sunX, horizon - H * 0.04, H * 0.035, 0, 2 * Math.PI);
    c.fill();
    clouds(5, horizon * 0.7, warm[2], 0.35);
    // Sea, then the sun's path on it.
    sky([[0, warm[2]], [0.15, '#2b4a6b'], [1, '#0e1a2b']], horizon, H);
    c.globalCompositeOperation = 'lighter';
    for (let i = 0; i < 160; i++) {
      const y = range(horizon, H);
      const spread = (y - horizon) * 0.5 + 10;
      c.globalAlpha = range(0.05, 0.25) * (1 - (y - horizon) / (H - horizon));
      c.fillStyle = warm[3];
      c.fillRect(sunX + range(-spread, spread), y, range(10, 60), 2);
    }
    c.globalCompositeOperation = 'source-over';
    c.globalAlpha = 1;
    // A headland on one side, with a lighthouse.
    const left = rnd() < 0.5;
    c.fillStyle = '#141018';
    c.beginPath();
    const cliffTop = horizon - H * range(0.08, 0.16);
    const edge = range(0.22, 0.35) * W;
    const pts: [number, number][] = [];
    for (let i = 0; i <= 20; i++) pts.push([(i / 20) * edge, cliffTop + Math.pow(i / 20, 3) * (H * 0.18) + range(-4, 4)]);
    c.moveTo(left ? 0 : W, H);
    for (const [x, y] of pts) c.lineTo(left ? x : W - x, y);
    c.lineTo(left ? edge * 1.1 : W - edge * 1.1, H);
    c.fill();
    const lx = left ? edge * 0.35 : W - edge * 0.35;
    c.fillRect(lx - 7, cliffTop - 70, 14, 72);
    glow(lx, cliffTop - 72, 60, '#fff2c0', 0.8);
  }

  if (scene === 'rooftops') {
    sky([[0, '#3f7fc4'], [0.7, '#9cc7ec'], [1, '#d9ecf7']], 0, H);
    clouds(6, H * 0.4, '#ffffff', 0.55);
    const walls = ['#f2d0a4', '#e9b8a0', '#f6e7c1', '#c9dbe3', '#f4c06a', '#e7a48f', '#ffffff', '#b9d3b5'];
    const roof = ['#b8532f', '#c4643a', '#a8452a', '#cf7445'];
    // Rows of houses climbing a hill, back to front.
    for (let row = 0; row < 7; row++) {
      const base = H * (0.38 + row * 0.1);
      let x = range(-60, 0);
      const shade = 1 - (6 - row) * 0.06;
      while (x < W) {
        const w = range(70, 150) * (1 + row * 0.12);
        const h = range(60, 130) * (1 + row * 0.1);
        const top = base - h + Math.sin(x / W * 3 + row) * 20;
        c.filter = `brightness(${shade})`;
        c.fillStyle = pick(walls);
        c.fillRect(x, top, w, H - top);
        c.fillStyle = pick(roof);
        c.beginPath();
        c.moveTo(x - 6, top);
        c.lineTo(x + w / 2, top - range(18, 34));
        c.lineTo(x + w + 6, top);
        c.fill();
        c.fillStyle = 'rgba(40,50,70,0.55)';
        const cols = Math.max(1, Math.floor(w / 36));
        for (let r = 0; r < 3; r++)
          for (let k = 0; k < cols; k++) {
            const wx = x + 10 + k * (w - 20) / cols;
            const wy = top + 16 + r * 34;
            if (wy + 22 < H) c.fillRect(wx, wy, Math.min(14, (w - 20) / cols - 8), 22);
          }
        c.filter = 'none';
        x += w + range(0, 8);
      }
    }
    vignette(0.25);
  }

  if (scene === 'mountains' || scene === 'lake') {
    const palette = pick([
      ['#9fc4e8', '#dcebf5', '#7d92ad', '#5b6f8c', '#3c4a63', '#232c3d'],
      ['#f3b28a', '#fbe2c4', '#a48aa6', '#7a6a8f', '#4f4867', '#2b2840'],
      ['#7fb2d9', '#e6f0f4', '#8aa39a', '#5f7d70', '#3d5a4d', '#1f342b'],
    ]);
    const lakeY = scene === 'lake' ? horizon + H * 0.06 : H;
    sky([[0, palette[0]], [1, palette[1]]], 0, lakeY);
    if (rnd() < 0.6) glow(range(0.2, 0.8) * W, H * 0.25, H * 0.4, '#fff8e0', 0.5);
    clouds(4, H * 0.35, '#ffffff', 0.35);
    for (let i = 0; i < 4; i++) {
      const base = H * (0.38 + i * 0.09);
      const pts = ridge(base, H * (0.16 - i * 0.025), 0.55, palette[2 + i], lakeY);
      if (i === 0) {
        // Snow on the highest ridge: the same line, a band below it.
        c.save();
        c.beginPath();
        c.moveTo(0, H);
        for (const [x, y] of pts) c.lineTo(x, y);
        c.lineTo(W, H);
        c.clip();
        const snow = c.createLinearGradient(0, base - H * 0.16, 0, base + H * 0.02);
        snow.addColorStop(0, 'rgba(255,255,255,0.95)');
        snow.addColorStop(1, 'rgba(255,255,255,0)');
        c.fillStyle = snow;
        c.fillRect(0, 0, W, H);
        c.restore();
      }
      // Haze between ridges.
      c.fillStyle = 'rgba(255,255,255,0.08)';
      c.fillRect(0, 0, W, lakeY);
    }
    if (scene === 'lake') reflect(lakeY, palette[5], 0.6);
    else ridge(H * 0.88, H * 0.04, 0.6, '#151c16');
    vignette(0.3);
  }

  if (scene === 'aurora') {
    sky([[0, '#030712'], [0.6, '#0b1d33'], [1, '#12324a']], 0, H);
    stars(500, horizon);
    c.globalCompositeOperation = 'lighter';
    for (let band = 0; band < 3; band++) {
      const y0 = H * range(0.15, 0.35);
      const amp = H * range(0.05, 0.12);
      const freq = range(1.5, 3.5);
      const phase = range(0, 6);
      const hue = pick([140, 150, 165, 120, 290]);
      c.filter = `blur(${Math.round(W / 200)}px)`;
      for (let x = 0; x < W; x += 3) {
        const y = y0 + Math.sin((x / W) * freq * Math.PI + phase) * amp + Math.sin(x / 37) * 8;
        const h = H * range(0.12, 0.3);
        const g = c.createLinearGradient(0, y - h, 0, y);
        g.addColorStop(0, `hsla(${hue + 120},80%,60%,0)`);
        g.addColorStop(0.7, `hsla(${hue},90%,60%,0.10)`);
        g.addColorStop(1, `hsla(${hue},90%,70%,0.02)`);
        c.fillStyle = g;
        c.fillRect(x, y - h, 4, h);
      }
    }
    c.filter = 'none';
    c.globalCompositeOperation = 'source-over';
    ridge(horizon - H * 0.05, H * 0.08, 0.55, '#05080c', horizon + 2);
    reflect(horizon, '#04101a', 0.5);
  }

  if (scene === 'blossom' || scene === 'pagoda') {
    const dusk = scene === 'pagoda';
    sky(
      dusk
        ? [[0, '#2e2a5a'], [0.5, '#b4587a'], [0.85, '#f39a6b'], [1, '#ffd6a0']]
        : [[0, '#a9cfee'], [0.7, '#e8f1f8'], [1, '#fbeef0']],
      0,
      H,
    );
    if (dusk) glow(W * range(0.3, 0.7), horizon, H * 0.45, '#ffd39a', 0.6);
    ridge(horizon, H * 0.05, 0.5, dusk ? '#4b3557' : '#b9c7d6');
    // A pagoda: tiers narrowing upwards.
    const px = W * range(0.3, 0.7);
    const tiers = 5;
    const tierH = H * 0.055;
    c.fillStyle = dusk ? '#1c1424' : '#6b4a46';
    for (let i = 0; i < tiers; i++) {
      const y = horizon - i * tierH;
      const w = W * (0.11 - i * 0.015);
      c.fillRect(px - w * 0.35, y - tierH, w * 0.7, tierH);
      c.beginPath();
      c.moveTo(px - w * 0.7, y - tierH * 0.65);
      c.quadraticCurveTo(px, y - tierH * 1.2, px + w * 0.7, y - tierH * 0.65);
      c.lineTo(px + w * 0.45, y - tierH * 0.95);
      c.lineTo(px - w * 0.45, y - tierH * 0.95);
      c.fill();
    }
    c.fillRect(px - 3, horizon - tiers * tierH - H * 0.06, 6, H * 0.06);
    ridge(horizon + H * 0.08, H * 0.02, 0.5, dusk ? '#140f18' : '#7a8f6a');
    if (!dusk || rnd() < 0.5) {
      // Blossom: dark branches across the top, pink clusters along them.
      const branches = 3;
      for (let b = 0; b < branches; b++) {
        let x = rnd() < 0.5 ? -20 : W + 20;
        let y = range(0, H * 0.35);
        const dir = x < 0 ? 1 : -1;
        let angle = range(-0.3, 0.3);
        const pts: [number, number][] = [];
        for (let i = 0; i < 40; i++) {
          pts.push([x, y]);
          angle += range(-0.25, 0.25);
          x += dir * Math.cos(angle) * W * 0.015;
          y += Math.sin(angle) * W * 0.012;
        }
        c.strokeStyle = '#2b1d1f';
        c.lineCap = 'round';
        for (let i = 1; i < pts.length; i++) {
          c.lineWidth = 14 * (1 - i / pts.length) + 2;
          c.beginPath();
          c.moveTo(...pts[i - 1]);
          c.lineTo(...pts[i]);
          c.stroke();
        }
        for (const [bx, by] of pts) {
          for (let k = 0; k < 14; k++) {
            c.globalAlpha = range(0.5, 0.95);
            c.fillStyle = pick(['#f7c6d4', '#f3aac0', '#fde2ea', '#ee93ad', '#ffffff']);
            c.beginPath();
            c.arc(bx + range(-40, 40), by + range(-30, 30), range(4, 11), 0, 2 * Math.PI);
            c.fill();
          }
        }
        c.globalAlpha = 1;
      }
    }
    vignette(0.25);
  }

  if (scene === 'skyline') {
    sky([[0, '#0a0e2a'], [0.55, '#3b1f5c'], [0.85, '#c04f6e'], [1, '#f08a5d']], 0, horizon);
    stars(120, horizon * 0.5);
    glow(W * range(0.2, 0.8), horizon, H * 0.5, '#ff9e6b', 0.35);
    let x = -20;
    while (x < W) {
      const w = range(40, 120);
      const h = range(0.12, 0.45) * H * (Math.abs(x - W / 2) < W * 0.2 ? 1.3 : 1);
      const top = horizon - h;
      c.fillStyle = pick(['#0d0f1c', '#121426', '#171a2e']);
      c.fillRect(x, top, w, h);
      if (rnd() < 0.25) {
        c.fillRect(x + w / 2 - 2, top - h * 0.15, 4, h * 0.15);
        glow(x + w / 2, top - h * 0.15, 10, '#ff4d4d', 0.9);
      }
      for (let wy = top + 8; wy < horizon - 6; wy += 12)
        for (let wx = x + 6; wx < x + w - 8; wx += 10)
          if (rnd() < 0.35) {
            c.fillStyle = pick(['#ffd98a', '#ffe9b8', '#bfe3ff', '#ffc46b']);
            c.globalAlpha = range(0.5, 1);
            c.fillRect(wx, wy, 5, 7);
          }
      c.globalAlpha = 1;
      x += w + range(2, 10);
    }
    reflect(horizon, '#0a0c1c', 0.55);
    vignette(0.35);
  }

  grain(10);
  return canvas.toDataURL('image/jpeg', 0.88);
}
