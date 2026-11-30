// Turns the repo's Markdown (docs/*.md and the README) into Starlight pages.
// docs/ stays the only source: nothing here is copied into the site.
//
// Plain functions of the Markdown text, so the loader, the sidebar in
// astro.config.ts and the tests share them.

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO_URL = 'https://github.com/buntec/castle';
export const BRANCH = 'main';
export const SITE = 'https://buntec.github.io';
export const BASE = '/castle';

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const DOCS_DIR = join(ROOT, 'docs');
export const README = join(ROOT, 'README.md');

/** Pages are docs/*.md, except those starting with `_`. */
const isPage = (file: string) => file.endsWith('.md') && !file.startsWith('_');

/** The pages under docs/: slug (file name without `.md`) and path. */
export function docFiles(): { slug: string; path: string }[] {
	return readdirSync(DOCS_DIR)
		.filter(isPage)
		.sort()
		.map((f) => ({ slug: f.slice(0, -3), path: join(DOCS_DIR, f) }));
}

/** The title and the Markdown without its H1 (Starlight shows the title). */
export function splitTitle(markdown: string, path: string): { title: string; body: string } {
	const lines = markdown.split('\n');
	let fence: string | null = null;
	for (let i = 0; i < lines.length; i++) {
		const line = lines[i];
		fence = nextFence(fence, line);
		if (fence === null && /^ {0,3}#[ \t]/.test(line)) {
			const title = line.replace(/^ {0,3}#[ \t]+/, '').replace(/\s+#*\s*$/, '').trim();
			lines.splice(i, 1);
			return { title, body: lines.join('\n') };
		}
	}
	return { title: basename(path, '.md'), body: markdown };
}

/** Tracks fenced code blocks: the open fence after `line`, or null. */
export function nextFence(open: string | null, line: string): string | null {
	const m = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
	if (!m) return open;
	const [, marks, rest] = m;
	if (open === null) {
		// A backtick fence's info string cannot contain backticks: that is
		// inline code at the start of a line.
		return marks[0] === '`' && rest.includes('`') ? null : marks;
	}
	return marks[0] === open[0] && marks.length >= open.length && rest.trim() === '' ? null : open;
}

/** Applies `fn` to the parts of `line` outside inline code spans. */
function outsideCode(line: string, fn: (text: string) => string): string {
	let out = '';
	let i = 0;
	let text = '';
	while (i < line.length) {
		if (line[i] !== '`') {
			text += line[i++];
			continue;
		}
		let n = 0;
		while (line[i + n] === '`') n++;
		// The span closes at the next run of exactly n backticks.
		const close = new RegExp(`(?<!\`)\`{${n}}(?!\`)`, 'g');
		close.lastIndex = i + n;
		const m = close.exec(line);
		if (!m) {
			text += line.slice(i, i + n);
			i += n;
			continue;
		}
		out += fn(text) + line.slice(i, m.index + n);
		text = '';
		i = m.index + n;
	}
	return out + fn(text);
}

const isUrl = (t: string) => /^[a-z][a-z0-9+.-]*:/i.test(t) || t.startsWith('//');

/**
 * Rewrites relative links in `markdown` (the file at `path`) for the site:
 * other docs become site pages, the README the landing page, anything
 * else in the repo a link to it on GitHub. Absolute URLs and `#anchors`
 * stay. Throws on a link to a file that does not exist, and on relative
 * images (the site does not serve them yet).
 */
export function rewriteLinks(markdown: string, path: string): string {
	const errors: string[] = [];
	const where = (line: number) => `${posix(relative(ROOT, path))}:${line}`;
	const fix = (target: string, line: number) => {
		try {
			return siteUrl(target, path);
		} catch (e) {
			errors.push(`${where(line)}: ${(e as Error).message}`);
			return target;
		}
	};
	let fence: string | null = null;
	const out = markdown.split('\n').map((line, i) => {
		const wasFenced = fence !== null;
		fence = nextFence(fence, line);
		if (wasFenced || fence !== null) return line;
		// Reference definitions: `[label]: target`.
		// Footnotes (`[^1]: text`) are not link definitions.
		const def = /^( {0,3}\[(?!\^)[^\]]+\]:\s*)(<[^>]+>|\S+)(.*)$/.exec(line);
		if (def) {
			const t = def[2].replace(/^<|>$/g, '');
			return def[1] + fix(t, i + 1) + def[3];
		}
		return outsideCode(line, (text) => {
			for (const m of text.matchAll(/!\[[^\]]*\]\(\s*<?([^)\s>]+)/g)) {
				if (!isUrl(m[1])) {
					errors.push(`${where(i + 1)}: relative image ${m[1]}: the site cannot show it (nor images from other hosts); extend site/ to serve it`);
				}
			}
			return text.replace(/\]\(\s*(<[^>]+>|[^)\s]+)(\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)/g, (_, t: string, title = '') => {
				return `](${fix(t.replace(/^<|>$/g, ''), i + 1)}${title})`;
			});
		});
	});
	if (errors.length) throw new Error(`broken links:\n${errors.join('\n')}`);
	return out.join('\n');
}

function siteUrl(target: string, from: string): string {
	if (isUrl(target) || target.startsWith('#') || target.startsWith('/')) return target;
	const hashAt = target.indexOf('#');
	const file = hashAt < 0 ? target : target.slice(0, hashAt);
	const hash = hashAt < 0 ? '' : target.slice(hashAt);
	let decoded: string;
	try {
		decoded = decodeURIComponent(file);
	} catch {
		throw new Error(`malformed link: ${target}`);
	}
	const abs = resolve(dirname(from), decoded);
	const rel = relative(ROOT, abs);
	if (rel === '..' || rel.startsWith(`..${sep}`) || isAbsolute(rel)) {
		throw new Error(`outside the repo: ${target}`);
	}
	if (!existsSync(abs)) throw new Error(`no such file: ${target}`);
	if (abs === README) return `${BASE}/${hash}`;
	if (dirname(abs) === DOCS_DIR && isPage(basename(abs))) {
		return `${BASE}/${basename(abs, '.md')}/${hash}`;
	}
	const kind = statSync(abs).isDirectory() ? 'tree' : 'blob';
	return `${REPO_URL}/${kind}/${BRANCH}/${posix(rel).split('/').map(encodeURIComponent).join('/')}${hash}`;
}

/**
 * The README as the landing page: intro paragraph as tagline (plain text),
 * badges and the pointer to this website dropped.
 */
export function landing(markdown: string): { title: string; tagline: string; body: string } {
	const { title, body } = splitTitle(markdown, README);
	const blocks = splitBlocks(body.trim());
	// Badge lines: only images wrapped in links.
	const isBadges = (b: string) => /^(\s*\[!\[[^\]]*\]\([^)]*\)\]\([^)]*\)\s*)+$/.test(b);
	// "Also on the web: <this site>" makes no sense on the site itself.
	const isSelfLink = (b: string) => !b.includes('\n') && b.includes(`](${SITE}${BASE}/)`);
	const rest = blocks.filter((b) => !isBadges(b) && !isSelfLink(b));
	const intro = rest.shift() ?? '';
	return { title, tagline: plainText(intro), body: rest.join('\n\n') };
}

/** Markdown split at blank lines, except those inside fenced code blocks. */
function splitBlocks(markdown: string): string[] {
	const blocks: string[][] = [[]];
	let fence: string | null = null;
	for (const line of markdown.split('\n')) {
		const wasFenced = fence !== null;
		fence = nextFence(fence, line);
		if (!wasFenced && line.trim() === '') {
			if (blocks[blocks.length - 1].length) blocks.push([]);
			continue;
		}
		blocks[blocks.length - 1].push(line);
	}
	return blocks.filter((b) => b.length).map((b) => b.join('\n'));
}

/** Markdown inline text as plain text: link text, no emphasis or code marks. */
export function plainText(markdown: string): string {
	return markdown
		.replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
		.replace(/[*`]+/g, '')
		.replace(/\s+/g, ' ')
		.trim();
}

export function editUrl(path: string): string {
	return `${REPO_URL}/edit/${BRANCH}/${posix(relative(ROOT, path))}`;
}

/** A file's text, with CRLF line endings made LF. */
export function read(path: string): string {
	return readFileSync(path, 'utf8').replace(/\r\n/g, '\n');
}

const posix = (p: string) => p.split(sep).join('/');
