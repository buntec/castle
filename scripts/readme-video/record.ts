/**
 * Records the README's demo of the web UI: `just readme-video` writes
 * target/readme-video.mp4.
 *
 * A throwaway store gets made-up files (`samples.ts`), uploaded under a
 * made-up home, and `castle serve` runs on it with a made-up HOME and no
 * config (`stack.ts`). Two pages, one dark and one light, are driven in step
 * through the same scenes (`scenes.ts`) and captured with the screencast;
 * ffmpeg wipes from one to the other at each scene's calm moment.
 *
 * Before anything is encoded, every page's DOM and storage are checked for
 * this machine's user name, full name, host name and paths: the video must
 * show nothing but the samples.
 */
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { writeFile } from 'node:fs/promises';
import { homedir, hostname, tmpdir, userInfo } from 'node:os';
import path from 'node:path';
import { chromium, type Browser, type BrowserContext, type Page } from 'playwright';
import { makeSamples, type Sample } from './samples';
import { scenes } from './scenes';
import { startStack, upload } from './stack';

export const width = 1440;
export const height = 900;
const scale = 2;
const fps = 30;
/** Playback speed: the scenes are paced for reading at this speed. */
const speed = 1.25;
/** How long a wipe from one theme to the other takes, in the video. */
const wipe = 1.0;

const repo = path.resolve(import.meta.dir, '..', '..');
const output = path.join(repo, 'target', 'readme-video.mp4');

/** What must never show: this machine's user, its name and where things are on it. */
function secrets(root: string): string[] {
  const user = userInfo().username;
  const names = [user, homedir(), hostname(), hostname().replace(/\.local$/, ''), repo, root, realpathSync(root)];
  // The full name: macOS's own `id` (a GNU one on PATH has no -F), else passwd.
  const full =
    process.platform === 'darwin'
      ? spawnSync('/usr/bin/id', ['-F'], { encoding: 'utf8' }).stdout
      : (spawnSync('getent', ['passwd', user], { encoding: 'utf8' }).stdout ?? '').split(':')[4]?.split(',')[0];
  if (!full?.trim()) console.warn('could not read your full name: not checking for it');
  for (const part of (full ?? '').trim().split(/\s+/)) if (part.length >= 3) names.push(part);
  return [...new Set(names.filter((n) => n && n.length >= 3))];
}

/** A cursor drawn into the page, which headless screenshots lack, and a ring on clicks. */
const cursorScript = () => {
  const install = () => {
    const cursor = document.createElement('div');
    cursor.setAttribute('aria-hidden', 'true');
    cursor.innerHTML =
      '<svg width="22" height="28" viewBox="0 0 22 28"><path d="M2 2 L2 22 L7.5 17 L11 25.5 L14.5 24 L11 15.8 L18.5 15.8 Z" fill="#111" stroke="#fff" stroke-width="1.6" stroke-linejoin="round"/></svg>';
    Object.assign(cursor.style, {
      position: 'fixed',
      left: '0',
      top: '0',
      zIndex: '2147483647',
      pointerEvents: 'none',
      transform: 'translate(-100px, -100px)',
      filter: 'drop-shadow(0 1px 2px rgb(0 0 0 / 35%))',
    });
    document.documentElement.append(cursor);
    let x = -100;
    let y = -100;
    addEventListener(
      'mousemove',
      (e: MouseEvent) => {
        x = e.clientX;
        y = e.clientY;
        cursor.style.transform = `translate(${x - 2}px, ${y - 2}px)`;
      },
      true,
    );
    addEventListener(
      'mousedown',
      () => {
        const ring = document.createElement('div');
        Object.assign(ring.style, {
          position: 'fixed',
          left: `${x - 18}px`,
          top: `${y - 18}px`,
          width: '36px',
          height: '36px',
          borderRadius: '50%',
          background: 'rgb(90 140 255 / 35%)',
          zIndex: '2147483646',
          pointerEvents: 'none',
          transition: 'transform 450ms ease-out, opacity 450ms ease-out',
          transform: 'scale(0.3)',
        });
        document.documentElement.append(ring);
        requestAnimationFrame(() => {
          ring.style.transform = 'scale(1.3)';
          ring.style.opacity = '0';
        });
        setTimeout(() => ring.remove(), 600);
      },
      true,
    );
  };
  if (document.documentElement) install();
  else addEventListener('DOMContentLoaded', install);
};

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const ease = (t: number) => (t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) ** 2 / 2);

/** The two pages, driven in step. Locators are found in the first page; layouts are the same. */
export class Demo {
  private x = width / 2;
  private y = height / 2;
  /** Times (screencast clock, s) of calm moments to wipe at. */
  readonly marks: number[] = [];
  constructor(
    readonly pages: Page[],
    private readonly check: () => Promise<void>,
  ) {}

  both<T>(fn: (page: Page) => Promise<T>): Promise<T[]> {
    return Promise.all(this.pages.map(fn));
  }

  pause(ms: number) {
    return sleep(ms);
  }

  /** Glide the cursor to a point, easing, both pages in step. */
  async moveTo(x: number, y: number, ms = 650) {
    const [x0, y0] = [this.x, this.y];
    const steps = Math.max(2, Math.round(ms / 16));
    for (let i = 1; i <= steps; i++) {
      const t = ease(i / steps);
      const px = x0 + (x - x0) * t;
      const py = y0 + (y - y0) * t;
      await this.both((p) => p.mouse.move(px, py));
      await sleep(ms / steps / 2);
    }
    [this.x, this.y] = [x, y];
  }

  /** Where `select` is in the first page, waiting for it in both. */
  async box(select: (page: Page) => ReturnType<Page['locator']>) {
    await this.both((p) => select(p).first().waitFor({ state: 'visible' }));
    const box = await select(this.pages[0]).first().boundingBox();
    assert(box, 'element has no box');
    return box;
  }

  async hover(select: (page: Page) => ReturnType<Page['locator']>, ms?: number) {
    let b = await this.box(select);
    await this.moveTo(b.x + b.width / 2, b.y + b.height / 2, ms);
    // The layout may have moved meanwhile (a view switched): follow it.
    for (let i = 0; i < 5; i++) {
      await sleep(80);
      b = await this.box(select);
      const [x, y] = [b.x + b.width / 2, b.y + b.height / 2];
      if (Math.abs(x - this.x) < 2 && Math.abs(y - this.y) < 2) break;
      await this.moveTo(x, y, 250);
    }
  }

  async click(select: (page: Page) => ReturnType<Page['locator']>, ms?: number) {
    await this.hover(select, ms);
    await sleep(120);
    await this.both((p) => p.mouse.down());
    await sleep(60);
    await this.both((p) => p.mouse.up());
  }

  async clickAt(x: number, y: number, ms?: number) {
    await this.moveTo(x, y, ms);
    await sleep(120);
    await this.both((p) => p.mouse.down());
    await sleep(60);
    await this.both((p) => p.mouse.up());
  }

  /** Press at one point, glide to another, release. */
  async drag(x1: number, y1: number, x2: number, y2: number) {
    await this.moveTo(x1, y1);
    await sleep(150);
    await this.both((p) => p.mouse.down());
    await this.moveTo(x2, y2, 900);
    await sleep(150);
    await this.both((p) => p.mouse.up());
  }

  /**
   * Scroll the panel holding `select` until it is `top` px from the top of
   * the window, easing, both pages in step; the cursor rests at (x, y). The
   * panel is scrolled, not wheeled: a wheel over a scrolling child (a text
   * box) would scroll that instead.
   */
  async scrollTo(select: (page: Page) => ReturnType<Page['locator']>, x: number, y: number, top: number, ms = 900) {
    await this.moveTo(x, y, 400);
    await this.box(select);
    await this.both((p) =>
      select(p)
        .first()
        .evaluate(
          (el, { top, ms }) => {
            let box: HTMLElement | null = el.parentElement;
            while (box && !(box.scrollHeight > box.clientHeight && /auto|scroll/.test(getComputedStyle(box).overflowY)))
              box = box.parentElement;
            if (!box) throw new Error('nothing to scroll');
            const scroller = box;
            const from = scroller.scrollTop;
            const by = el.getBoundingClientRect().top - top;
            const ease = (t: number) => (t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) ** 2 / 2);
            return new Promise<void>((resolve) => {
              const start = performance.now();
              const step = (now: number) => {
                const t = Math.min(1, (now - start) / ms);
                scroller.scrollTop = from + by * ease(t);
                if (t < 1) requestAnimationFrame(step);
                else resolve();
              };
              requestAnimationFrame(step);
            });
          },
          { top, ms },
        ),
    );
  }

  async type(text: string, delay = 85) {
    for (const ch of text) {
      await this.both((p) => p.keyboard.type(ch));
      await sleep(delay);
    }
  }

  async press(key: string) {
    await this.both((p) => p.keyboard.press(key));
  }

  /** Both pages settled, nothing leaking: a moment to wipe at. */
  async calm() {
    // The UI shows a progress bar while it loads results.
    await this.both((p) => p.getByRole('progressbar', { name: 'Searching' }).waitFor({ state: 'hidden' }));
    await this.check();
    await sleep(300);
    this.marks.push(Date.now() / 1000);
  }

  /** Check for leaks without marking. */
  verify() {
    return this.check();
  }
}

type Frame = { file: string; time: number };

async function capture(context: BrowserContext, page: Page, dir: string) {
  mkdirSync(dir, { recursive: true });
  const cdp = await context.newCDPSession(page);
  const frames: Frame[] = [];
  const writes: Promise<void>[] = [];
  cdp.on('Page.screencastFrame', ({ data, metadata, sessionId }) => {
    void cdp.send('Page.screencastFrameAck', { sessionId }).catch(() => {});
    const file = path.join(dir, `${String(frames.length).padStart(6, '0')}.jpg`);
    frames.push({ file, time: metadata.timestamp ?? Date.now() / 1000 });
    writes.push(writeFile(file, Buffer.from(data, 'base64')));
  });
  await cdp.send('Page.startScreencast', {
    format: 'jpeg',
    quality: 92,
    maxWidth: width * scale,
    maxHeight: height * scale,
  });
  return {
    frames,
    stop: async () => {
      await cdp.send('Page.stopScreencast');
      await Promise.all(writes);
    },
  };
}

/** A frame list for ffmpeg's concat demuxer, from `start` to `end`: each frame lasts until the next. */
function frameList(frames: Frame[], start: number, end: number, file: string) {
  const from = Math.max(0, frames.findLastIndex((f) => f.time <= start));
  const used = frames.slice(from).filter((f, i) => i === 0 || f.time < end);
  const lines = used.map((f, i) => {
    const begin = Math.max(f.time, start);
    const next = used[i + 1]?.time ?? end;
    return `file '${f.file}'\nduration ${(next - begin).toFixed(6)}`;
  });
  writeFileSync(file, `${lines.join('\n')}\nfile '${used[used.length - 1].file}'\n`);
}

function encode(dir: string, lists: string[], marks: number[], length: number) {
  const [W, H] = [1920, 1200];
  // Each wipe swaps themes: even ones to the second page (light), odd ones
  // back. The first page is used once more, as the start.
  const copies = [1 + Math.floor(marks.length / 2), Math.ceil(marks.length / 2)];
  const graph: string[] = [];
  for (const [i, n] of copies.entries())
    graph.push(
      `[${i}:v]fps=${fps},scale=${W}:${H}:flags=lanczos,format=yuv420p,setsar=1,split=${n}${Array.from({ length: n }, (_, k) => `[s${i}_${k}]`).join('')}`,
    );
  // The wipe: a bright edge sweeping left to right, the new theme behind it.
  // e = smoothstep(1 - P), written out: st()/ld() registers are shared by
  // the threads that run the expression, and race.
  const e = '(1-P)*(1-P)*(1+2*P)';
  const expr = `'if(lt(abs(X-W*${e}),2),if(PLANE,128,255),if(lt(X,W*${e}),B,A))'`;
  let current = '[s0_0]';
  const used = [1, 0];
  marks.forEach((mark, k) => {
    const to = k % 2 === 0 ? 1 : 0;
    const source = `[s${to}_${used[to]++}]`;
    const at = mark.toFixed(3);
    graph.push(`${source}trim=start=${at},setpts=PTS-STARTPTS[n${k}]`);
    graph.push(`${current}[n${k}]xfade=transition=custom:duration=${wipe * speed}:offset=${at}:expr=${expr}[w${k}]`);
    current = `[w${k}]`;
  });
  graph.push(`${current}setpts=PTS/${speed},fps=${fps}[out]`);
  const script = path.join(dir, 'graph.txt');
  writeFileSync(script, graph.join(';\n'));
  mkdirSync(path.dirname(output), { recursive: true });
  const args = ['-y', '-loglevel', 'error'];
  for (const list of lists) args.push('-f', 'concat', '-safe', '0', '-i', list);
  args.push(
    '-/filter_complex',
    script,
    '-map',
    '[out]',
    '-t',
    (length / speed).toFixed(3),
    '-c:v',
    'libx264',
    '-preset',
    'slow',
    '-crf',
    '22',
    '-tune',
    'animation',
    '-pix_fmt',
    'yuv420p',
    '-map_metadata',
    '-1',
    '-movflags',
    '+faststart',
    output,
  );
  const r = spawnSync('ffmpeg', args, { stdio: 'inherit' });
  assert.equal(r.status, 0, 'ffmpeg failed');
}

/**
 * The samples, made once into target/ (they take a minute) and reused:
 * READMEVIDEO_FRESH=1 makes them again.
 */
async function cachedSamples(browser: Browser): Promise<Sample[]> {
  const dir = path.join(repo, 'target', 'readme-video-samples');
  const list = path.join(dir, 'samples.json');
  if (!process.env.READMEVIDEO_FRESH && existsSync(list)) return JSON.parse(readFileSync(list, 'utf8'));
  console.log('making samples');
  rmSync(dir, { recursive: true, force: true });
  const samples = await makeSamples(browser, dir);
  writeFileSync(list, JSON.stringify(samples));
  return samples;
}

async function main() {
  const root = mkdtempSync(path.join(tmpdir(), 'castle-readme-video-'));
  const forbidden = secrets(root);
  // Chromium, not the headless shell: it has the PDF viewer the UI previews PDFs in.
  // A real 2x display, not an emulated one: Chromium's PDF viewer ignores the
  // emulation and lays itself out at half size. The window is taller than
  // the page by the height of headless Chromium's (invisible) toolbar.
  const browser = await chromium.launch({
    channel: 'chromium',
    headless: true,
    args: [`--force-device-scale-factor=${scale}`, `--window-size=${width},${height + 87}`],
  });
  let stop = () => {};
  try {
    const samples = await cachedSamples(browser);
    console.log('starting castle');
    const stack = await startStack(path.join(root, 'castle'));
    stop = stack.stop;
    await upload(stack, samples);

    const contexts: BrowserContext[] = [];
    const pages: Page[] = [];
    for (const scheme of ['dark', 'light'] as const) {
      const context = await browser.newContext({
        viewport: null,
        colorScheme: scheme,
        locale: 'en-US',
        timezoneId: 'UTC',
        reducedMotion: 'no-preference',
      });
      await context.addInitScript(cursorScript);
      const page = await context.newPage();
      page.on('pageerror', (e) => console.error(`${scheme} page error:`, e.message));
      contexts.push(context);
      pages.push(page);
    }

    const check = async () => {
      for (const page of pages) {
        const text = await page.evaluate(() =>
          [document.documentElement.outerHTML, JSON.stringify(localStorage), JSON.stringify(sessionStorage), location.href].join('\n'),
        );
        const lower = text.toLowerCase();
        for (const s of forbidden)
          assert(!lower.includes(s.toLowerCase()), `the page shows something of this machine (${s === userInfo().username ? 'the user name' : 'a private name or path'}): not recording it`);
      }
    };

    for (const page of pages) {
      const size = await page.evaluate(() => [innerWidth, innerHeight, devicePixelRatio]);
      assert.deepEqual(size, [width, height, scale], 'the window is not the size the scenes expect');
    }
    await Promise.all(pages.map((p) => p.goto(`${stack.url}/#token=${stack.token}`)));
    await Promise.all(pages.map((p) => p.waitForLoadState('networkidle')));
    await check();

    const captures = await Promise.all(pages.map((p, i) => capture(contexts[i], p, path.join(root, `frames-${i}`))));
    const demo = new Demo(pages, check);
    const start = Date.now() / 1000;
    await sleep(500);
    try {
      await scenes(demo);
    } catch (e) {
      // Where it stopped, to see why (in the temporary directory, removed unless KEEP).
      await Promise.all(pages.map((p, i) => p.screenshot({ path: path.join(root, `failed-${i}.png`) })));
      throw e;
    }
    await sleep(800);
    const end = Date.now() / 1000;
    await Promise.all(captures.map((c) => c.stop()));
    await check();

    const lists = captures.map((c, i) => {
      const file = path.join(root, `frames-${i}.txt`);
      frameList(c.frames, start, end, file);
      return file;
    });
    console.log(`encoding ${((end - start) / speed).toFixed(1)} s`);
    encode(root, lists, demo.marks.map((m) => m - start), end - start);

    // The file carries no metadata of this machine: no such text anywhere in it.
    const bytes = readFileSync(output).toString('latin1').toLowerCase();
    for (const s of forbidden) assert(!bytes.includes(s.toLowerCase()), 'the video file names something of this machine');
    console.log(output);
  } finally {
    stop();
    await browser.close();
    if (process.env.KEEP) console.log(`kept ${root}`);
    else rmSync(root, { recursive: true, force: true });
  }
}

if (import.meta.main) await main();
