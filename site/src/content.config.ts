import { defineCollection } from 'astro:content';
import type { Loader, LoaderContext } from 'astro/loaders';
import { docsSchema } from '@astrojs/starlight/schema';
import { sep } from 'node:path';
import { pathToFileURL } from 'node:url';
import {
	BASE,
	DOCS_DIR,
	README,
	REPO_URL,
	docFiles,
	editUrl,
	landing,
	read,
	rewriteLinks,
	splitTitle,
} from './sources';

// Pages come straight from ../docs/*.md and ../README.md: nothing is copied.
function repoDocsLoader(): Loader {
	return {
		name: 'castle-repo-docs',
		async load(context: LoaderContext) {
			await loadAll(context);
			const { watcher, logger } = context;
			if (!watcher) return;
			watcher.add([DOCS_DIR, README]);
			// One reload at a time; changes during a reload trigger one more.
			let running: Promise<void> | null = null;
			let again = false;
			const reload = async () => {
				if (running) {
					again = true;
					return;
				}
				do {
					again = false;
					running = loadAll(context).catch((e: Error) => logger.error(e.message));
					await running;
				} while (again);
				running = null;
			};
			watcher.on('all', (_event, changed) => {
				if (changed === README || changed === DOCS_DIR || changed.startsWith(DOCS_DIR + sep)) void reload();
			});
		},
	};
}

/** Renders every page, then replaces the store: a failure keeps the last good pages. */
async function loadAll({ store, parseData, renderMarkdown, generateDigest }: LoaderContext) {
	// Links are rewritten in the whole file first, so errors name the right line.
	const pages: { id: string; path: string; data: Record<string, unknown>; body: string }[] = [];

	const readme = landing(rewriteLinks(read(README), README));
	pages.push({
		id: 'index',
		path: README,
		data: {
			// The tab reads "Overview | castle", not "castle | castle".
			title: 'Overview',
			description: readme.tagline,
			template: 'splash',
			hero: {
				title: escapeHtml(readme.title),
				tagline: escapeHtml(readme.tagline),
				actions: [
					{ text: 'Get started', link: `${BASE}/install/`, icon: 'right-arrow' },
					{ text: 'GitHub', link: REPO_URL, icon: 'github', variant: 'minimal' },
				],
			},
		},
		body: readme.body,
	});

	for (const { slug, path } of docFiles()) {
		if (slug === 'index') throw new Error('docs/index.md would replace the landing page (the README): rename it');
		const { title, body } = splitTitle(rewriteLinks(read(path), path), path);
		pages.push({ id: slug, path, data: { title }, body });
	}

	const entries = [];
	for (const page of pages) {
		const data = await parseData({
			id: page.id,
			data: { ...page.data, editUrl: editUrl(page.path) },
			filePath: page.path,
		});
		const rendered = await renderMarkdown(page.body, { fileURL: pathToFileURL(page.path) });
		entries.push({ id: page.id, data, body: page.body, rendered, digest: generateDigest(page.body) });
	}
	store.clear();
	for (const entry of entries) store.set(entry);
}

function escapeHtml(s: string): string {
	return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

export const collections = {
	docs: defineCollection({ loader: repoDocsLoader(), schema: docsSchema() }),
};
