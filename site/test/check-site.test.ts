import { afterEach, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { checkSite } from '../scripts/check-site';

let dist = '';
afterEach(() => rmSync(dist, { recursive: true, force: true }));

/** A site in a temp dir: path → HTML body (or file contents). */
function site(files: Record<string, string>): string {
	dist = mkdtempSync(join(tmpdir(), 'castle-site-'));
	for (const [path, body] of Object.entries(files)) {
		mkdirSync(dirname(join(dist, path)), { recursive: true });
		writeFileSync(join(dist, path), path.endsWith('.html') ? `<html><body>${body}</body></html>` : body);
	}
	return dist;
}

const page = '<h2 id="find">find</h2><h3 id="--near">--near</h3>';

test('a good site has no problems', () => {
	const d = site({
		'index.html': '<a href="/castle/commands/#--near">x</a><a href="#top" id="top">t</a><a href="https://example.com/">e</a>',
		'commands/index.html': page + '<a href="/castle/">home</a><img src="/castle/a.png" srcset="/castle/a.png 1x, /castle/a.png 2x">',
		'a.png': '',
		'style.css': 'body { background: url(/castle/a.png) }',
	});
	expect(checkSite(d)).toEqual([]);
});

test('broken links and anchors', () => {
	const d = site({
		'index.html': [
			'<a href="/castle/nope/">1</a>',
			'<a href="/castle/commands/#nope">2</a>',
			'<a href="/castle/commands#find">3</a>',
			'<a href="/castle/../package.json">4</a>',
			'<a href="commands/">5</a>',
			'<a href="/castle/commands/#%E0%A4%A">6</a>',
			'<a data-href="x" href="/castle/missing/">7</a>',
		].join(''),
		'commands/index.html': page,
	});
	const problems = checkSite(d);
	expect(problems).toHaveLength(7);
	expect(problems.join('\n')).toContain('broken anchor: /castle/commands/#nope');
	expect(problems.join('\n')).toContain('broken link (missing): /castle/commands#find');
	expect(problems.join('\n')).toContain('malformed anchor');
	expect(problems.join('\n')).toContain('/castle/missing/');
});

test('links to the site from outside it', () => {
	const d = site({ 'index.html': '', 'commands/index.html': page });
	const skill = [
		'Docs: https://buntec.github.io/castle/ ; see https://buntec.github.io/castle/commands/#--near.',
		'(https://buntec.github.io/castle/commands/#nope) `https://buntec.github.io/castle/gone/`',
		'https://example.com/castle/nope/ https://buntec.github.io/castle-extras/',
		'http://buntec.github.io/castle/commands/',
		'[https://buntec.github.io/castle/](https://buntec.github.io/castle/) **https://buntec.github.io/castle/commands/#find**!',
		'https://buntec.github.io/castle https://buntec.github.io/castle#top',
	].join('\n');
	expect(checkSite(d, '/castle', { 'SKILL.md': skill })).toEqual([
		'SKILL.md: broken anchor: /castle/commands/#nope',
		'SKILL.md: broken link (missing): /castle/gone/',
		'SKILL.md: not https: http://buntec.github.io/castle/commands/',
		'SKILL.md: no / after /castle: https://buntec.github.io/castle',
		'SKILL.md: no / after /castle: https://buntec.github.io/castle#top',
	]);
});

test('loads from other hosts or outside the base', () => {
	const d = site({
		'index.html': [
			'<script src="https://cdn.example.com/x.js"></script>',
			'<img src="/a.png" srcset="/castle/a.png 1x, https://cdn.example.com/b.png 2x">',
			'<link href="//fonts.example.com/f.css" rel="stylesheet">',
			'<link rel="canonical" href="https://example.com/castle/">',
			'<div style="background: url(&quot;https://example.com/bg.png&quot;)"></div>',
			'<code>url(https://example.com) in prose is fine</code>',
		].join(''),
		'a.png': '',
		'x.css': '@import "https://fonts.example.com/f.css";',
	});
	const problems = checkSite(d).join('\n');
	expect(problems).toContain('another host: https://cdn.example.com/x.js');
	expect(problems).toContain('another host: https://cdn.example.com/b.png');
	expect(problems).toContain('outside /castle/ or relative: /a.png');
	expect(problems).toContain('another host: //fonts.example.com/f.css');
	expect(problems).toContain('another host: https://example.com/bg.png');
	expect(problems).toContain('x.css: loads from another host');
	expect(problems).not.toContain('canonical');
	expect(problems).not.toContain('in prose');
	expect(checkSite(d)).toHaveLength(6);
});
