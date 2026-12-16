import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync } from 'node:fs';
import path from 'node:path';
import { cachedSamples, sampleDir } from './cache';
import { DEVICE } from './samples';

const repo = path.resolve(import.meta.dir, '../..');
const store = path.join(repo, '.dev/store');
const staging = path.join(repo, '.dev/seed-tmp');

// Match the current and prototype markers in docs/store-format.md without
// starting Cargo on every dev server restart.
export function storeExists(dir: string): boolean {
  const marker = path.join(dir, 'castle-store.json');
  if (statSync(marker, { throwIfNoEntry: false })?.isFile()) {
    const text = readFileSync(marker, 'utf8');
    if (/^\s*\{\s*(?:"castle_store_format"\s*:\s*1|"castle_store"\s*:\s*[12])\s*\}\s*$/.test(text)) return true;
    throw new Error(`Invalid or unsupported Castle store marker at ${marker}`);
  }
  if (existsSync(dir) && readdirSync(dir).length) {
    throw new Error(`Refusing to replace non-empty directory ${dir}`);
  }
  return false;
}

async function seed(empty: boolean) {
  if (storeExists(store)) return;
  rmSync(staging, { recursive: true, force: true });
  try {
    const tmp = path.join(staging, 'store');
    const source = empty ? path.join(staging, 'empty') : path.join(sampleDir, 'Users');
    if (empty) mkdirSync(source, { recursive: true });
    else await cachedSamples();

    const args = ['run', '--quiet', '--', '--store', tmp, 'ingest', source, '--device', DEVICE, '--no-ocr'];
    if (!empty) args.push('--root-path', sampleDir);
    const result = spawnSync('cargo', args, { cwd: repo, stdio: 'inherit' });
    if (result.status !== 0) throw new Error('Creating the dev store failed');
    renameSync(tmp, store);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  try {
    await seed(process.argv.includes('--empty'));
  } catch (error) {
    console.error(error instanceof Error ? error.message : error);
    process.exitCode = 1;
  }
}
