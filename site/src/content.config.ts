import { defineCollection } from 'astro:content';
import type { Loader, LoaderContext } from 'astro/loaders';
import { docsSchema } from '@astrojs/starlight/schema';
import { pathToFileURL } from 'node:url';
import {
	DOCS_DIR,
	README,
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
			context.watcher?.add([DOCS_DIR, README]);
			context.watcher?.on('all', async (_event, changed) => {
				if (changed === README || changed.startsWith(DOCS_DIR)) await loadAll(context);
			});
		},
	};
}

async function loadAll({ store, parseData, renderMarkdown, generateDigest }: LoaderContext) {
	const pages: { id: string; path: string; data: Record<string, unknown>; body: string }[] = [];

	const readme = landing(read(README));
	pages.push({
		id: 'index',
		path: README,
		data: {
			title: readme.title,
			description: readme.tagline,
			template: 'splash',
			hero: {
				tagline: escapeHtml(readme.tagline),
				actions: [
					{ text: 'Get started', link: '/castle/install/', icon: 'right-arrow' },
					{ text: 'GitHub', link: 'https://github.com/buntec/castle', icon: 'github', variant: 'minimal' },
				],
			},
		},
		body: readme.body,
	});

	for (const { slug, path } of docFiles()) {
		const { title, body } = splitTitle(read(path), path);
		pages.push({ id: slug, path, data: { title }, body });
	}

	store.clear();
	for (const page of pages) {
		const body = rewriteLinks(page.body, page.path);
		const data = await parseData({
			id: page.id,
			data: { ...page.data, editUrl: editUrl(page.path) },
			filePath: page.path,
		});
		const rendered = await renderMarkdown(body, { fileURL: pathToFileURL(page.path) });
		store.set({ id: page.id, data, body, rendered, digest: generateDigest(body) });
	}
}

function escapeHtml(s: string): string {
	return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

export const collections = {
	docs: defineCollection({ loader: repoDocsLoader(), schema: docsSchema() }),
};
