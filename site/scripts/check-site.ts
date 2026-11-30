// Checks the built site in dist/:
// - every internal link and anchor points at a page and an id that exist;
// - every file a page loads exists, and none comes from another host
//   (fonts, scripts, styles, images).
// Exits non-zero on any problem, so `bun run build` fails.

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { BASE } from '../src/sources';

function walk(dir: string): string[] {
	return readdirSync(dir).flatMap((f) => {
		const p = join(dir, f);
		return statSync(p).isDirectory() ? walk(p) : [p];
	});
}

const decodeEntities = (s: string) =>
	s.replace(/&amp;/g, '&').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>');

const external = (url: string) => /^([a-z][a-z0-9+.-]*:)?\/\//i.test(url);
const inline = (url: string) => /^(data|blob):/i.test(url);

/** The problems in the site built into `dist`, for `base`. */
export function checkSite(dist: string, base = BASE): string[] {
	const problems: string[] = [];
	const files = walk(dist);
	const html = files.filter((f) => f.endsWith('.html'));

	const ids = new Map<string, Set<string>>();
	const idsOf = (file: string) => {
		let s = ids.get(file);
		if (!s) {
			const text = readFileSync(file, 'utf8');
			s = new Set([...text.matchAll(/\sid="([^"]*)"/g)].map((m) => decodeEntities(m[1])));
			ids.set(file, s);
		}
		return s;
	};

	/** The file in `dist` that a site path names, or an error. */
	const resolvePath = (path: string): { file: string } | { error: string } => {
		if (!path.startsWith(`${base}/`)) return { error: `outside ${base}/ or relative` };
		let rel: string;
		try {
			rel = decodeURIComponent(path.slice(base.length + 1).split('?')[0]);
		} catch {
			return { error: 'malformed' };
		}
		const file = join(dist, rel === '' || rel.endsWith('/') ? join(rel, 'index.html') : rel);
		const inDist = relative(dist, file);
		if (inDist.startsWith(`..${sep}`) || isAbsolute(inDist)) return { error: 'outside the site' };
		// A directory without its trailing slash is a broken link too.
		if (!existsSync(file) || !statSync(file).isFile()) return { error: 'missing' };
		return { file };
	};

	for (const file of html) {
		const page = relative(dist, file);
		const text = readFileSync(file, 'utf8');

		for (const m of text.matchAll(/<a\s(?:[^>]*\s)?href="([^"]*)"/g)) {
			const href = decodeEntities(m[1]);
			if (external(href) || /^[a-z][a-z0-9+.-]*:/i.test(href)) continue;
			const hashAt = href.indexOf('#');
			const path = hashAt < 0 ? href : href.slice(0, hashAt);
			const hash = hashAt < 0 ? '' : href.slice(hashAt + 1);
			let target = file;
			if (path) {
				const r = resolvePath(path);
				if ('error' in r) {
					problems.push(`${page}: broken link (${r.error}): ${href}`);
					continue;
				}
				target = r.file;
			}
			if (!hash || !target.endsWith('.html')) continue;
			let id: string;
			try {
				id = decodeURIComponent(hash);
			} catch {
				problems.push(`${page}: malformed anchor: ${href}`);
				continue;
			}
			if (!idsOf(target).has(id)) problems.push(`${page}: broken anchor: ${href}`);
		}

		// Anything the browser fetches by itself must come from this site.
		const loads: string[] = [];
		for (const m of text.matchAll(/<(?:script|img|iframe|source|audio|video|embed|track|input)\s(?:[^>]*\s)?src="([^"]*)"/g)) {
			loads.push(m[1]);
		}
		for (const m of text.matchAll(/\s(?:srcset|imagesrcset)="([^"]*)"/g)) {
			for (const candidate of m[1].split(',')) {
				const url = candidate.trim().split(/\s+/)[0];
				if (url) loads.push(url);
			}
		}
		for (const m of text.matchAll(/<link\s[^>]*>/g)) {
			const href = /\shref="([^"]*)"/.exec(m[0]);
			// A canonical or alternate page or the sitemap is not fetched.
			if (href && !/\srel="(canonical|alternate|sitemap)"/.test(m[0])) loads.push(href[1]);
		}
		const styles = [
			...[...text.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)].map((m) => m[1]),
			...[...text.matchAll(/\sstyle="([^"]*)"/g)].map((m) => decodeEntities(m[1])),
		];
		for (const css of styles) loads.push(...cssLoads(css));

		for (const raw of loads) {
			const url = decodeEntities(raw.trim());
			if (inline(url) || url === '') continue;
			if (external(url)) {
				problems.push(`${page}: loads from another host: ${url}`);
				continue;
			}
			const r = resolvePath(url.split('#')[0]);
			if ('error' in r) problems.push(`${page}: loads a file that is ${r.error}: ${url}`);
		}
	}

	for (const css of files.filter((f) => f.endsWith('.css'))) {
		for (const url of cssLoads(readFileSync(css, 'utf8'))) {
			if (external(url)) problems.push(`${relative(dist, css)}: loads from another host: ${url}`);
		}
	}
	return problems;
}

/** The URLs a style sheet loads: `url(...)` and `@import "..."`. */
function cssLoads(css: string): string[] {
	return [...css.matchAll(/url\(\s*['"]?([^'")]+)|@import\s+['"]([^'"]+)/g)].map((m) => (m[1] ?? m[2]).trim());
}

if (import.meta.main) {
	const dist = join(dirname(fileURLToPath(import.meta.url)), '..', 'dist');
	const problems = checkSite(dist);
	if (problems.length) {
		console.error(problems.join('\n'));
		console.error(`\n${problems.length} problem(s) in the built site`);
		process.exit(1);
	}
	console.log(`checked ${walk(dist).filter((f) => f.endsWith('.html')).length} pages: links, anchors, no third-party requests`);
}
