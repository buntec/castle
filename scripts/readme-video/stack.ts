/**
 * A throwaway castle for the demo: a new store in a temporary directory, the
 * samples uploaded into it as the web UI's *Add files* would, and `castle
 * serve` on it. The server gets a made-up HOME and no config of the user's.
 */
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import path from 'node:path';
import { DEVICE, type Sample } from './samples';

/** `tailnet` is where the stand-in for Tailscale would forward TAILNET to. */
export type Stack = { url: string; token: string; root: string; tailnet?: string; stop: () => Promise<void> };

/** The made-up machine name that `fakeTailscale` reports. */
export const TAILNET = 'desk.example.ts.net';

const repo = path.resolve(import.meta.dir, '..', '..');

/** The release binary, built here unless CASTLE_BIN names one. */
export function castleBin(): string {
  if (process.env.CASTLE_BIN) return process.env.CASTLE_BIN;
  const r = spawnSync('cargo', ['build', '--release', '--locked', '--quiet'], { cwd: repo, stdio: 'inherit' });
  if (r.status !== 0) throw new Error('cargo build failed');
  return path.join(repo, 'target', 'release', 'castle');
}

const freePort = () =>
  new Promise<number>((resolve, reject) => {
    const server = createServer();
    server.listen(0, '127.0.0.1', () => {
      const port = (server.address() as { port: number }).port;
      server.close(() => resolve(port));
    });
    server.on('error', reject);
  });

/** Only what castle and its tools need from the environment, and a made-up home. */
function env(root: string, extra: Record<string, string> = {}): Record<string, string> {
  const home = path.join(root, 'home');
  mkdirSync(home, { recursive: true });
  return {
    PATH: process.env.PATH ?? '/usr/bin:/bin',
    HOME: home,
    XDG_CONFIG_HOME: path.join(home, '.config'),
    XDG_DATA_HOME: path.join(home, '.local', 'share'),
    XDG_CACHE_HOME: path.join(home, '.cache'),
    TMPDIR: path.join(root, 'tmp'),
    LANG: 'en_US.UTF-8',
    TZ: 'UTC',
    CASTLE_STORE: path.join(root, 'store'),
    ...extra,
  };
}

/**
 * A `tailscale` that knows one machine and only writes down its route, or
 * refuses to. Put it first on PATH, so that castle never talks to the real one.
 * It must outlive castle, which would find the real one without it. `calls`
 * lists castle's process ID and the arguments.
 */
function fakeTailscale(root: string, refuse: boolean) {
  const dir = path.join(root, 'bin');
  const route = path.join(root, 'route');
  mkdirSync(dir, { recursive: true });
  writeFileSync(route, '');
  writeFileSync(
    path.join(dir, 'tailscale'),
    `#!/bin/sh
echo "$PPID $*" >> '${path.join(root, 'calls')}'
case "$*" in
  "status --json")
    echo '{"BackendState":"Running","Self":{"DNSName":"${TAILNET}."},"CertDomains":["${TAILNET}"]}' ;;
  "serve status --json") cat '${route}' ;;
  "serve --bg --yes --https="*)
    ${refuse ? 'echo refused >&2; exit 1' : ':'}
    echo "{\\"Web\\":{\\"${TAILNET}:\${4#--https=}\\":{\\"Handlers\\":{\\"/\\":{\\"Proxy\\":\\"$5\\"}}}}}" > '${route}' ;;
  "serve --https="*" --set-path=/ off") : > '${route}' ;;
  *) echo "unexpected: $*" >&2; exit 1 ;;
esac
`,
    { mode: 0o755 },
  );
  const works = spawnSync(path.join(dir, 'tailscale'), ['status', '--json'], { encoding: 'utf8' });
  if (works.status !== 0 || !works.stdout.includes(TAILNET)) throw new Error('the stand-in for tailscale does not run');
  return { dir, target: () => /"Proxy":"([^"]+)"/.exec(readFileSync(route, 'utf8'))?.[1] };
}

/** Start castle. It has exited by the time this fails or `stop` is done. */
export async function startStack(root: string, { tailnet = false }: { tailnet?: boolean | 'refused' } = {}): Promise<Stack> {
  const bin = castleBin();
  const empty = path.join(root, 'empty');
  mkdirSync(empty, { recursive: true });
  mkdirSync(path.join(root, 'tmp'), { recursive: true });
  const created = spawnSync(bin, ['ingest', '--device', DEVICE, empty], { env: env(root), stdio: ['ignore', 'ignore', 'inherit'] });
  if (created.status !== 0) throw new Error('creating the store failed');

  const port = await freePort();
  const token = randomBytes(16).toString('hex');
  const fake = tailnet ? fakeTailscale(root, tailnet === 'refused') : undefined;
  const child: ChildProcess = spawn(bin, ['serve', '--no-open', '--port', String(port), ...(fake ? ['--tailscale'] : [])], {
    env: env(root, { CASTLE_WEB_TOKEN: token, ...(fake && { PATH: `${fake.dir}:${process.env.PATH ?? '/usr/bin:/bin'}` }) }),
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  const exited = new Promise<void>((resolve) => {
    child.once('exit', () => resolve());
    child.once('error', () => resolve()); // It never started.
  });
  // Also when this script is cut short.
  const kill = () => child.kill('SIGKILL');
  process.once('exit', kill);
  const stop = async () => {
    child.kill('SIGTERM');
    const late = setTimeout(kill, 20000);
    await exited;
    clearTimeout(late);
    process.off('exit', kill);
  };
  let stderr = '';
  child.stderr!.on('data', (d) => (stderr += d));
  const url = `http://127.0.0.1:${port}`;
  try {
    for (let i = 0; ; i++) {
      if (child.exitCode !== null) throw new Error(`castle serve exited: ${stderr}`);
      try {
        await fetch(`${url}/api/session`, { method: 'POST', body: token });
        break;
      } catch {
        if (i > 100) throw new Error(`castle serve did not start: ${stderr}`);
        await Bun.sleep(100);
      }
    }
    // castle prints the tailnet's address once the route is up.
    for (let i = 0; fake && !stderr.includes(`on the tailnet at https://${TAILNET}`); i++) {
      if (i > 100 || stderr.includes('not on the tailnet yet')) throw new Error(`no tailnet route: ${stderr}`);
      await Bun.sleep(100);
    }
  } catch (error) {
    await stop();
    throw error;
  }
  return { url, token, root, tailnet: fake?.target(), stop };
}

/** Upload the samples, as *Add files* does: a manifest line, then the bytes. */
export async function upload(stack: Stack, samples: Sample[]) {
  const session = await fetch(`${stack.url}/api/session`, {
    method: 'POST',
    headers: { Origin: stack.url, 'Content-Type': 'application/json' },
    body: JSON.stringify({ token: stack.token }),
  });
  if (!session.ok) throw new Error(`session: ${session.status} ${await session.text()}`);
  const cookie = session.headers.getSetCookie().map((c) => c.split(';')[0]).join('; ');
  for (let i = 0; i < samples.length; i += 10) {
    const batch = samples.slice(i, i + 10);
    const bytes = batch.map((s) => readFileSync(s.file));
    const manifest = {
      device: DEVICE,
      allow_removed: false,
      ocr: false,
      tags: [],
      files: batch.map((s, j) => ({ path: s.path, size: bytes[j].length, modified: s.modified })),
    };
    const r = await fetch(`${stack.url}/api/ingest`, {
      method: 'POST',
      headers: { Origin: stack.url, Cookie: cookie, 'Content-Type': 'application/octet-stream' },
      body: new Blob([JSON.stringify(manifest), '\n', ...bytes]),
    });
    const reply = await r.json().catch(() => null);
    if (!r.ok || !reply?.files?.every((f: { status: string }) => f.status === 'stored' || f.status === 'known'))
      throw new Error(`upload: ${r.status} ${JSON.stringify(reply)}`);
  }
}
