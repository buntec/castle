// Checks the built site in dist/:
// - every internal link and anchor points at a page and an id that exist;
// - nothing is loaded from another host (fonts, scripts, styles, images).
// Exits non-zero on any problem, so `bun run build` fails.

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { BASE } from '../src/sources';

const DIST = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist');

function walk(dir: string): string[] {
	return readdirSync(dir).flatMap((f) => {
		const p = join(dir, f);
		return statSync(p).isDirectory() ? walk(p) : [p];
	});
}

const files = walk(DIST);
const html = files.filter((f) => f.endsWith('.html'));
const ids = new Map<string, Set<string>>();
const idsOf = (file: string) => {
	let s = ids.get(file);
	if (!s) {
		const text = readFileSync(file, 'utf8');
		s = new Set([...text.matchAll(/\sid="([^"]*)"/g)].map((m) => decode(m[1])));
		ids.set(file, s);
	}
	return s;
};
const decode = (s: string) =>
	s.replace(/&amp;/g, '&').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>');

const problems: string[] = [];

for (const file of html) {
	const page = relative(DIST, file);
	const text = readFileSync(file, 'utf8');

	for (const m of text.matchAll(/<a\s[^>]*?href="([^"]*)"/g)) {
		const href = decode(m[1]);
		if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith('//')) continue;
		const [path, hash] = href.split('#', 2) as [string, string | undefined];
		let target = file;
		if (path) {
			if (!path.startsWith(`${BASE}/`)) {
				problems.push(`${page}: link outside ${BASE}/ or relative: ${href}`);
				continue;
			}
			const rel = path.slice(BASE.length + 1).split('?')[0];
			target = join(DIST, rel.endsWith('/') || rel === '' ? join(rel, 'index.html') : rel);
			if (!existsSync(target)) {
				problems.push(`${page}: broken link: ${href}`);
				continue;
			}
		}
		if (hash && target.endsWith('.html') && !idsOf(target).has(decodeURIComponent(hash))) {
			problems.push(`${page}: broken anchor: ${href}`);
		}
	}

	// Anything the browser fetches by itself must come from this site.
	const loads = [
		...text.matchAll(/<(?:script|img|iframe|source|audio|video|embed)\s[^>]*?\ssrc="([^"]*)"/g),
		...text.matchAll(/<link\s[^>]*?href="([^"]*)"/g),
		...text.matchAll(/\ssrcset="([^"]*)"/g),
		...text.matchAll(/url\(\s*['"]?([^'")]+)/g),
		...text.matchAll(/@import\s+['"]([^'"]+)/g),
	];
	for (const m of loads) {
		// A <link> to the canonical page or the sitemap is not fetched.
		if (/rel="(canonical|alternate|sitemap)"/.test(m[0])) continue;
		const url = m[1].trim();
		if (/^(https?:)?\/\//i.test(url)) problems.push(`${page}: loads from another host: ${url}`);
		else if (url.startsWith(`${BASE}/`) && !existsSync(join(DIST, url.slice(BASE.length + 1).split(/[?#]/)[0])))
			problems.push(`${page}: missing file: ${url}`);
	}
}

for (const css of files.filter((f) => f.endsWith('.css'))) {
	const text = readFileSync(css, 'utf8');
	for (const m of text.matchAll(/(?:url\(\s*['"]?|@import\s+['"])((?:https?:)?\/\/[^'")\s]+)/g)) {
		problems.push(`${relative(DIST, css)}: loads from another host: ${m[1]}`);
	}
}

if (problems.length) {
	console.error(problems.join('\n'));
	console.error(`\n${problems.length} problem(s) in the built site`);
	process.exit(1);
}
console.log(`checked ${html.length} pages: links, anchors, no third-party requests`);
