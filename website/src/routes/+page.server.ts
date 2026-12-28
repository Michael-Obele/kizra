import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { marked } from 'marked';
import type { PageServerLoad } from './$types';

function stripTitleBlock(markdown: string): string {
	const withoutH1 = markdown.replace(/^\uFEFF?\s*#\s+.*(?:\r?\n|$)/, '');
	const firstH2 = withoutH1.search(/^##\s/m);
	return (firstH2 >= 0 ? withoutH1.slice(firstH2) : withoutH1).trim();
}

export const load: PageServerLoad = async () => {
	// The repo-root CHANGELOG.md sits one level above website/ (process.cwd()
	// when running `bun run build` in website/). Paths relative to
	// import.meta.url are only a fallback: Vite bundles this server file
	// under .svelte-kit/output, so src-relative paths stop resolving there.
	const candidates = [
		resolve(process.cwd(), '../CHANGELOG.md'),
		resolve(process.cwd(), '../../CHANGELOG.md'),
		new URL('../../../CHANGELOG.md', import.meta.url),
		new URL('../../CHANGELOG.md', import.meta.url)
	];

	for (const candidate of candidates) {
		try {
			const markdown = stripTitleBlock(await readFile(candidate, 'utf8'));
			if (!markdown) return { changelogHtml: null };
			const html: string = await marked.parse(markdown);
			const withHashes = html.replace(/\(([0-9a-f]{7,40})\)/g, '<code class="hash">$1</code>');
			const withGroups = withHashes.replace(
				/<h3>(Changed|Fixed|Added|Removed|Security)<\/h3>/g,
				'<h3 class="group">$1</h3>'
			);
			return { changelogHtml: withGroups };
		} catch {
			// Try the next candidate; a missing changelog degrades below.
		}
	}

	return { changelogHtml: null };
};
