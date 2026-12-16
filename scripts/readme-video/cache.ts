import { spawnSync } from 'node:child_process';
import { existsSync, lstatSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import type { Browser } from 'playwright';
import { makeSamples, type Sample } from './samples';

export const sampleDir = path.resolve(import.meta.dir, '../../target/demo-samples');

// Recording already has a browser. Seeding only needs Playwright on a cache miss.
async function launchBrowser() {
  for (const args of [['install', '--frozen-lockfile'], ['x', 'playwright', 'install', 'chromium']]) {
    const result = spawnSync('bun', args, { cwd: import.meta.dir, stdio: 'inherit' });
    if (result.status !== 0) throw new Error(`bun ${args.join(' ')} failed`);
  }
  const { chromium } = await import('playwright');
  return chromium.launch({ channel: 'chromium' });
}

// A cache can be moved with the checkout or partially cleaned. Resolve files
// here so recording and CLI ingest both read the same complete sample tree.
export function readSamples(dir: string): Sample[] | undefined {
  const list = path.join(dir, 'samples.json');
  if (!existsSync(list)) return;
  const samples: Sample[] = JSON.parse(readFileSync(list, 'utf8'));
  if (!samples.length) return;
  for (const sample of samples) {
    sample.file = path.join(dir, sample.path);
    if (!lstatSync(sample.file, { throwIfNoEntry: false })?.isFile()) return;
  }
  return samples;
}

export async function cachedSamples(browser?: Browser): Promise<Sample[]> {
  const list = path.join(sampleDir, 'samples.json');
  if (!process.env.READMEVIDEO_FRESH) {
    const cached = readSamples(sampleDir);
    if (cached) return cached;
  }

  console.log('Making demo samples for the first run (about a minute)…');
  for (const tool of ['ffmpeg', 'zip']) {
    if (!Bun.which(tool)) throw new Error(`Making demo samples requires ${tool} on PATH`);
  }
  // An interrupted refresh must never leave the old manifest over a partial tree.
  rmSync(list, { force: true });
  rmSync(sampleDir, { recursive: true, force: true });
  const painter = browser ?? (await launchBrowser());
  try {
    const samples = await makeSamples(painter, sampleDir);
    // Only a complete manifest marks the cache ready.
    writeFileSync(list + '.tmp', JSON.stringify(samples));
    renameSync(list + '.tmp', list);
    return samples;
  } finally {
    if (!browser) await painter.close();
  }
}
