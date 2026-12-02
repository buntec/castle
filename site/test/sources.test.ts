import { describe, expect, test } from 'bun:test';
import { join } from 'node:path';
import { BASE, DOCS_DIR, INDEX, REPO_URL, ROOT, docFiles, landing, nextFence, plainText, read, rewriteLinks, splitTitle } from '../src/sources';

// A doc that need not exist: links resolve against the real repo around it.
const DOC = join(DOCS_DIR, 'example.md');

describe('splitTitle', () => {
	test('takes the first heading and drops it', () => {
		expect(splitTitle('Intro\n# Title #\n\ntext\n# Other', DOC)).toEqual({
			title: 'Title',
			body: 'Intro\n\ntext\n# Other',
		});
	});
	test('skips headings in code blocks', () => {
		expect(splitTitle('```sh\n# a comment\n```\n# Real', DOC).title).toBe('Real');
	});
	test('an indented heading counts', () => {
		expect(splitTitle('  # Title\ntext', DOC)).toEqual({ title: 'Title', body: 'text' });
	});
	test('falls back to the file name', () => {
		expect(splitTitle('no heading', DOC).title).toBe('example');
	});
});

describe('nextFence', () => {
	test('opens and closes', () => {
		expect(nextFence(null, '```sh')).toBe('```');
		expect(nextFence('```', '```')).toBeNull();
		expect(nextFence('````', '```')).toBe('````');
		expect(nextFence('~~~', '```')).toBe('~~~');
	});
	test('inline code at the start of a line is no fence', () => {
		expect(nextFence(null, '```code``` and more')).toBeNull();
	});
});

describe('rewriteLinks', () => {
	const rw = (md: string) => rewriteLinks(md, DOC);

	test('docs become site pages, docs/index.md the landing page', () => {
		expect(rw('[a](commands.md#find) [b](index.md#quick-tour) [c](index.md)')).toBe(
			`[a](${BASE}/commands/#find) [b](${BASE}/#quick-tour) [c](${BASE}/)`,
		);
	});
	test('other repo files (including README.md) and directories go to GitHub', () => {
		expect(rw('[r](../README.md) [j](../justfile) [f](../frontend)')).toBe(
			`[r](${REPO_URL}/blob/main/README.md) [j](${REPO_URL}/blob/main/justfile) [f](${REPO_URL}/tree/main/frontend)`,
		);
	});
	test('reference definitions, titles and angle brackets', () => {
		expect(rw('[x]: commands.md\n[y](<store.md> "Store")')).toBe(
			`[x]: ${BASE}/commands/\n[y](${BASE}/store/ "Store")`,
		);
	});
	test('absolute URLs and anchors stay', () => {
		const md = '[a](https://example.com/x.md) [b](#here) [c](mailto:someone@example.com)';
		expect(rw(md)).toBe(md);
	});
	test('code is left alone', () => {
		const md = '```\n[x](missing.md)\n```\n`[y](missing.md)` ``a ` [z](missing.md)``';
		expect(rw(md)).toBe(md);
	});
	test('links in a line after inline code are rewritten', () => {
		expect(rw('`code` [a](store.md)')).toBe(`\`code\` [a](${BASE}/store/)`);
	});
	test('broken links fail with the right line', () => {
		expect(() => rw('# T\n\n[x](missing.md)')).toThrow('docs/example.md:3: no such file: missing.md');
	});
	test('links outside the repo fail', () => {
		expect(() => rw('[x](../../outside.md)')).toThrow('outside the repo');
	});
	test('relative images fail', () => {
		expect(() => rw('![a map](map.png)')).toThrow('relative image');
		expect(rw('![a map](https://example.com/map.png)')).toBe('![a map](https://example.com/map.png)');
	});
	test('titles in single quotes or parentheses; footnotes stay', () => {
		expect(rw("[a](store.md 'S') [b](store.md (S))")).toBe(`[a](${BASE}/store/ 'S') [b](${BASE}/store/ (S))`);
		expect(rw('[^1]: A note.')).toBe('[^1]: A note.');
	});
	test('a missing file is named as written', () => {
		expect(() => rw('[x](no%20such.md)')).toThrow('no such file: no%20such.md');
	});
});

describe('landing', () => {
	const md = [
		'# castle',
		'',
		'An **archive** for [files](https://example.com).',
		'',
		'## Quick tour',
		'',
		'text',
	].join('\n');
	test('first paragraph becomes the tagline', () => {
		expect(landing(md)).toEqual({
			title: 'castle',
			tagline: 'An archive for files.',
			body: '## Quick tour\n\ntext',
		});
	});
	test('blank lines in code blocks are kept', () => {
		expect(landing('# c\n\nintro\n\n```\na\n\n\nb\n```').body).toBe('```\na\n\n\nb\n```');
	});
	test('docs/index.md has an intro and sections, and is excluded from docFiles()', () => {
		const l = landing(rewriteLinks(read(INDEX), INDEX));
		expect(l.title).toBe('castle');
		expect(l.tagline.length).toBeGreaterThan(20);
		expect(l.body).toContain('## Quick tour');
		expect(docFiles().map((d) => d.slug)).not.toContain('index');
	});
});

test('plainText', () => {
	expect(plainText('a `b` [c](d)\n**e**')).toBe('a b c e');
});

test('ROOT is the repo', () => {
	expect(require('node:fs').existsSync(join(ROOT, 'Cargo.toml'))).toBe(true);
});
