// Turns the repo's Markdown (docs/*.md and the README) into Starlight pages.
// docs/ stays the only source: nothing here is copied into the site.
//
// Plain functions of the Markdown text, so the loader and the sidebar in
// astro.config.ts share them.

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO_URL = 'https://github.com/buntec/castle';
export const BRANCH = 'main';
export const SITE = 'https://buntec.github.io';
export const BASE = '/castle';

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const DOCS_DIR = join(ROOT, 'docs');
export const README = join(ROOT, 'README.md');

/** The pages under docs/: slug (file name without `.md`) and path. */
export function docFiles(): { slug: string; path: string }[] {
	return readdirSync(DOCS_DIR)
		.filter((f) => f.endsWith('.md') && !f.startsWith('_'))
		.sort()
		.map((f) => ({ slug: f.slice(0, -3), path: join(DOCS_DIR, f) }));
}

/** The first `# ` heading outside code blocks, or the file name. */
export function titleOf(markdown: string, path: string): string {
	return splitTitle(markdown, path).title;
}

/** The title and the Markdown without its H1 (Starlight shows the title). */
export function splitTitle(markdown: string, path: string): { title: string; body: string } {
	const lines = markdown.split('\n');
	let fence: string | null = null;
	for (let i = 0; i < lines.length; i++) {
		const line = lines[i];
		fence = nextFence(fence, line);
		if (fence === null && /^# /.test(line)) {
			const title = line.slice(2).replace(/\s+#*\s*$/, '').trim();
			lines.splice(i, 1);
			return { title, body: lines.join('\n') };
		}
	}
	return { title: basename(path, '.md'), body: markdown };
}

/** Tracks fenced code blocks: the open fence after `line`, or null. */
function nextFence(open: string | null, line: string): string | null {
	const m = /^ {0,3}(`{3,}|~{3,})/.exec(line);
	if (!m) return open;
	if (open === null) return m[1];
	return m[1][0] === open[0] && m[1].length >= open.length && line.trim() === m[1] ? null : open;
}

/**
 * Rewrites relative links in `markdown` (the file at `path`) for the site:
 * other docs become site pages, the README the landing page, anything
 * else in the repo a link to it on GitHub. Absolute URLs and `#anchors`
 * stay. Throws on a link to a file that does not exist.
 */
export function rewriteLinks(markdown: string, path: string): string {
	const errors: string[] = [];
	const fix = (target: string, line: number) => {
		try {
			return siteUrl(target, path);
		} catch (e) {
			errors.push(`${relative(ROOT, path)}:${line}: ${(e as Error).message}`);
			return target;
		}
	};
	let fence: string | null = null;
	const out = markdown.split('\n').map((line, i) => {
		const wasFenced = fence !== null;
		fence = nextFence(fence, line);
		if (wasFenced || fence !== null) return line;
		// Reference definitions: `[label]: target`.
		const def = /^( {0,3}\[[^\]]+\]:\s*)(<[^>]+>|\S+)(.*)$/.exec(line);
		if (def) {
			const t = def[2].replace(/^<|>$/g, '');
			return def[1] + fix(t, i + 1) + def[3];
		}
		// Inline links and images, outside inline code.
		return line
			.split(/(`+[^`]*`+)/)
			.map((part, j) =>
				j % 2 === 1
					? part
					: part.replace(/\]\(\s*(<[^>]+>|[^)\s]+)(\s+"[^"]*")?\s*\)/g, (_, t: string, title = '') => {
							return `](${fix(t.replace(/^<|>$/g, ''), i + 1)}${title})`;
						}),
			)
			.join('');
	});
	if (errors.length) throw new Error(`broken links:\n${errors.join('\n')}`);
	return out.join('\n');
}

function siteUrl(target: string, from: string): string {
	if (/^[a-z][a-z0-9+.-]*:/i.test(target) || target.startsWith('#') || target.startsWith('/')) {
		return target;
	}
	const hashAt = target.indexOf('#');
	const file = hashAt < 0 ? target : target.slice(0, hashAt);
	const hash = hashAt < 0 ? '' : target.slice(hashAt);
	const abs = resolve(dirname(from), decodeURIComponent(file));
	if (!existsSync(abs)) throw new Error(`no such file: ${target}`);
	if (abs === README) return `${BASE}/${hash}`;
	if (dirname(abs) === DOCS_DIR && abs.endsWith('.md')) {
		return `${BASE}/${basename(abs, '.md')}/${hash}`;
	}
	const rel = relative(ROOT, abs);
	if (rel.startsWith('..')) throw new Error(`outside the repo: ${target}`);
	const kind = statSync(abs).isDirectory() ? 'tree' : 'blob';
	return `${REPO_URL}/${kind}/${BRANCH}/${rel.split('\\').join('/')}${hash}`;
}

/** The README as the landing page: intro paragraph as tagline, badges dropped. */
export function landing(markdown: string): { title: string; tagline: string; body: string } {
	const { title, body } = splitTitle(markdown, README);
	const blocks = body.trim().split(/\n{2,}/);
	// Badge lines: only images wrapped in links.
	const isBadges = (b: string) => /^(\s*\[!\[[^\]]*\]\([^)]*\)\]\([^)]*\)\s*)+$/.test(b);
	const rest = blocks.filter((b) => !isBadges(b));
	const intro = rest.shift() ?? '';
	return { title, tagline: intro.replace(/\s+/g, ' ').trim(), body: rest.join('\n\n') };
}

export function editUrl(path: string): string {
	return `${REPO_URL}/edit/${BRANCH}/${relative(ROOT, path)}`;
}

export function read(path: string): string {
	return readFileSync(path, 'utf8');
}
