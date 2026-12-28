<script lang="ts">
	import '../app.css';
	import favicon from '#lib/assets/favicon.svg';
	import { page } from '$app/state';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Download, ArrowUpRight, Sun, Moon } from '@lucide/svelte';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	const releasesUrl = 'https://github.com/Michael-Obele/kizra/releases';
	const sourceUrl = 'https://github.com/Michael-Obele/kizra';

	let isDark = $state(
		typeof document !== 'undefined' && document.documentElement.classList.contains('dark')
	);
	const themeLabel = $derived(isDark ? 'Switch to light theme' : 'Switch to dark theme');

	function toggleTheme() {
		isDark = !isDark;
		document.documentElement.classList.toggle('dark', isDark);
		try {
			localStorage.setItem('kizra-theme', isDark ? 'dark' : 'light');
		} catch (error) {}
	}

	const pathname = $derived(page.url.pathname);
	const isHome = $derived(pathname === '/');
	const isAbout = $derived(pathname === '/about' || pathname.startsWith('/about/'));

	const navLinkClass =
		'inline-flex min-h-11 items-center px-2 py-2 text-sm text-muted-foreground no-underline hover:text-foreground max-sm:px-1 max-sm:text-[13px]';
	const navWideLinkClass =
		'hidden min-h-11 items-center px-2 py-2 text-sm text-muted-foreground no-underline hover:text-foreground sm:inline-flex';
	const navActiveClass = 'font-semibold text-foreground underline decoration-pine decoration-2 underline-offset-8';
</script>

<svelte:head>
	<link rel="icon" href={favicon} />
</svelte:head>

<a
	href="#content"
	class="sr-only focus:not-sr-only focus:absolute focus:top-2 focus:left-2 focus:z-50 focus:inline-flex focus:min-h-11 focus:items-center focus:rounded-md focus:bg-primary focus:px-4 focus:text-primary-foreground"
>
	Skip to content
</a>

<header>
	<div class="wrap flex flex-nowrap items-center justify-between gap-x-2 border-b border-border py-2 sm:gap-x-3 sm:py-3">
		<a
			href="/"
			class="inline-flex min-h-11 shrink-0 items-center gap-2 text-base font-bold tracking-tight text-foreground no-underline sm:text-lg"
			aria-label="Kizra home"
		>
			<svg
				viewBox="0 0 32 32"
				class="size-5 shrink-0"
				aria-hidden="true"
				focusable="false"
			>
				<rect x="4" y="5" width="16" height="16" rx="4" fill="currentColor" />
				<rect
					x="12"
					y="11"
					width="16"
					height="16"
					rx="4"
					fill="none"
					stroke="var(--pine)"
					stroke-width="2.5"
				/>
			</svg>
			Kizra
		</a>

		<div class="flex flex-nowrap items-center gap-x-0.5 sm:gap-x-2">
			<nav aria-label="Primary" class="flex flex-nowrap items-center">
				<a href="/" class={`${navLinkClass} ${isHome ? navActiveClass : ''}`} aria-current={isHome ? 'page' : undefined}>
					Home
				</a>
				<a
					href="/about"
					class={`${navLinkClass} ${isAbout ? navActiveClass : ''}`}
					aria-current={isAbout ? 'page' : undefined}
				>
					About
				</a>
				<a href="/#changelog" class={navWideLinkClass}>Changelog</a>
				<a
					href={releasesUrl}
					target="_blank"
					rel="noopener noreferrer"
					class={`${navWideLinkClass} gap-1`}
				>
					Releases
					<ArrowUpRight class="size-3.5" aria-hidden="true" />
				</a>
			</nav>
			<Button
				variant="outline"
				size="icon"
				class="ml-0.5 h-11 min-h-11 w-11 min-w-11 shrink-0 sm:ml-1"
				aria-label={themeLabel}
				aria-pressed={isDark}
				onclick={toggleTheme}
			>
				<span class="flex size-5 items-center justify-center dark:hidden">
					<Moon class="size-5" aria-hidden="true" />
				</span>
				<span class="hidden size-5 items-center justify-center dark:flex">
					<Sun class="size-5" aria-hidden="true" />
				</span>
			</Button>
			<Button
				href={releasesUrl}
				target="_blank"
				rel="noopener noreferrer"
				size="lg"
				class="ml-0.5 h-11 min-h-11 shrink-0 px-4 max-sm:px-3 max-sm:text-sm sm:ml-1"
			>
				<Download aria-hidden="true" />
				Download
			</Button>
		</div>
	</div>
</header>

<main id="content">
	{@render children()}
</main>

<footer>
	<div class="wrap border-t border-border">
		<div class="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 py-6">
		<p class="max-w-xl text-sm text-muted-foreground">
			Kizra is an unofficial fork of the Zed editor and is not affiliated with Zed Industries.
		</p>
		<nav aria-label="Footer" class="flex flex-wrap items-center gap-x-2">
			<a
				href={releasesUrl}
				target="_blank"
				rel="noopener noreferrer"
				class="inline-flex min-h-11 items-center gap-1 px-2 text-sm font-medium text-foreground underline-offset-4 hover:text-pine hover:underline"
			>
				Releases
				<ArrowUpRight class="size-3.5" aria-hidden="true" />
			</a>
			<a
				href={sourceUrl}
				target="_blank"
				rel="noopener noreferrer"
				class="inline-flex min-h-11 items-center gap-1 px-2 text-sm font-medium text-foreground underline-offset-4 hover:text-pine hover:underline"
			>
				Source
				<ArrowUpRight class="size-3.5" aria-hidden="true" />
			</a>
			<a
				href="/about"
				class="inline-flex min-h-11 items-center px-2 text-sm font-medium text-foreground underline-offset-4 hover:text-pine hover:underline"
			>
				About
			</a>
		</nav>
		</div>
	</div>
</footer>
