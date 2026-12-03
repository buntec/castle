import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { satteri } from '@astrojs/markdown-satteri';
import { BASE, REPO_URL, SITE, docFiles } from './src/sources';

// Sidebar groups by file name under docs/. Pages not listed here (new ones)
// show up under "More", so adding a doc never needs a change to the site.
const groups: [string, string[]][] = [
	['Getting started', ['install', 'commands']],
	['Using', ['web-ui', 'metadata', 'config', 'backups', 'agent-skill']],
	['Internals', ['store', 'store-format', 'performance', 'development']],
];

function sidebar() {
	const slugs = docFiles().map((d) => d.slug);
	const listed = new Set(groups.flatMap(([, s]) => s));
	const all: [string, string[]][] = [
		...groups,
		['More', slugs.filter((s) => !listed.has(s))],
	];
	return all
		.map(([label, items]) => ({ label, items: items.filter((s) => slugs.includes(s)).map((slug) => ({ slug })) }))
		.filter((g) => g.items.length > 0);
}

export default defineConfig({
	site: SITE,
	base: BASE,
	trailingSlash: 'always',
	// Keep `--flag` as written: smart punctuation would make it an en dash,
	// and heading anchors would no longer match GitHub's.
	markdown: { processor: satteri({ features: { smartPunctuation: false } }) },
	// The logo is in the repo's assets/, outside the site: let `astro dev` serve it.
	vite: { server: { fs: { allow: ['.', '../assets'] } } },
	integrations: [
		starlight({
			title: 'castle',
			logo: { light: '../assets/castle.svg', dark: '../assets/castle-dark.svg', alt: '' },
			customCss: ['./src/styles/castle.css'],
			description: 'A self-hosted, content-addressed archive for immutable personal files.',
			social: [{ icon: 'github', label: 'GitHub', href: REPO_URL }],
			sidebar: sidebar(),
			lastUpdated: false,
			pagination: true,
		}),
	],
});
