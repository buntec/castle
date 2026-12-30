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
export type Stack = { url: string; token: string; root: string; tailnet?: string; stop: () => void };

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
 * A `tailscale` that knows one machine and only writes down its route. Put it
 * first on PATH, so that castle never talks to the real one.
 */
function fakeTailscale(root: string) {
  const dir = path.join(root, 'bin');
  const route = path.join(root, 'route');
  mkdirSync(dir, { recursive: true });
  writeFileSync(route, '');
  writeFileSync(
    path.join(dir, 'tailscale'),
    `#!/bin/sh
case "$*" in
  "status --json")
    echo '{"BackendState":"Running","Self":{"DNSName":"${TAILNET}."},"CertDomains":["${TAILNET}"]}' ;;
  "serve status --json") cat '${route}' ;;
  "serve --bg --yes --https="*)
    echo "{\\"Web\\":{\\"${TAILNET}:\${4#--https=}\\":{\\"Handlers\\":{\\"/\\":{\\"Proxy\\":\\"$5\\"}}}}}" > '${route}' ;;
  "serve --https="*" --set-path=/ off") : > '${route}' ;;
  *) echo "unexpected: $*" >&2; exit 1 ;;
esac
`,
    { mode: 0o755 },
  );
  return { dir, target: () => /"Proxy":"([^"]+)"/.exec(readFileSync(route, 'utf8'))?.[1] };
}

export async function startStack(root: string, { tailnet = false } = {}): Promise<Stack> {
  const bin = castleBin();
  const empty = path.join(root, 'empty');
  mkdirSync(empty, { recursive: true });
  mkdirSync(path.join(root, 'tmp'), { recursive: true });
  const created = spawnSync(bin, ['ingest', '--device', DEVICE, empty], { env: env(root), stdio: ['ignore', 'ignore', 'inherit'] });
  if (created.status !== 0) throw new Error('creating the store failed');

  const port = await freePort();
  const token = randomBytes(16).toString('hex');
  const fake = tailnet ? fakeTailscale(root) : undefined;
  const child: ChildProcess = spawn(bin, ['serve', '--no-open', '--port', String(port), ...(fake ? ['--tailscale'] : [])], {
    env: env(root, { CASTLE_WEB_TOKEN: token, ...(fake && { PATH: `${fake.dir}:${process.env.PATH ?? '/usr/bin:/bin'}` }) }),
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  let stderr = '';
  child.stderr!.on('data', (d) => (stderr += d));
  const url = `http://127.0.0.1:${port}`;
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
  for (let i = 0; fake && !stderr.includes(`https://${TAILNET}`); i++) {
    if (i > 100) throw new Error(`no tailnet route: ${stderr}`);
    await Bun.sleep(100);
  }
  return { url, token, root, tailnet: fake?.target(), stop: () => child.kill('SIGTERM') };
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
