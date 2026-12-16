import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, renameSync, rmSync, statSync } from 'node:fs';
import path from 'node:path';
import { cachedSamples, sampleDir } from './cache';
import { DEVICE } from './samples';

const repo = path.resolve(import.meta.dir, '../..');
const store = path.join(repo, '.dev/store');
const staging = path.join(repo, '.dev/seed-tmp');

async function seed(empty: boolean) {
  if (statSync(path.join(store, 'castle-store.json'), { throwIfNoEntry: false })?.isFile()) return;
  if (existsSync(store) && readdirSync(store).length) {
    throw new Error(`Refusing to replace non-empty directory ${store}`);
  }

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

try {
  await seed(process.argv.includes('--empty'));
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
  process.exitCode = 1;
}
