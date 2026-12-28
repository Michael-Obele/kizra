<script lang="ts">
	import { Button } from '#lib/components/ui/button/index.js';
	import { Download } from '@lucide/svelte';

	const releasesUrl = 'https://github.com/Michael-Obele/kizra/releases';

	const eyebrowClass = 'font-serif text-sm text-pine italic';
	const wrapClass = 'wrap pt-16 pb-16 sm:pt-24 sm:pb-20';

	type Fact = {
		term: string;
		text: string;
	};

	const facts: Fact[] = [
		{
			term: 'Unofficial fork',
			text: 'Kizra is an unofficial fork of the Zed editor. It is not affiliated with, endorsed by, or connected to Zed Industries. The Zed name and logo belong to Zed Industries.'
		},
		{
			term: 'License',
			text: 'Kizra is GPL-3.0-or-later, same as the parts it changes.'
		},
		{
			term: 'Upstream sync',
			text: 'It tracks stable Zed releases and merges them in by automated sync.'
		},
		{
			term: 'Where changes live',
			text: 'Fork changes live in one crate, kizra_fork, wired in by one init call. Small named seams in upstream files each have a line budget in fork/fork.toml, checked by script/fork-check.'
		},
		{
			term: 'The name',
			text: 'It started life renamed from Zed-Nightly to Kizra in December 2026.'
		},
		{
			term: 'Platforms',
			text: 'Linux is the shipped platform today. macOS and Windows packaging still carry upstream names.'
		}
	];
</script>

<svelte:head>
	<title>About Kizra. An unofficial fork of the Zed editor</title>
	<meta
		name="description"
		content="Kizra is an unofficial fork of the Zed editor. It is not affiliated with, endorsed by, or connected to Zed Industries. Read the facts about the fork, its license, and its sync."
	/>
</svelte:head>

<section aria-labelledby="about-title">
	<div class={wrapClass}>
		<p class={eyebrowClass}>- About</p>
		<h1
			id="about-title"
			class="mt-4 text-5xl leading-[1.05] font-bold tracking-[-0.03em] text-foreground sm:text-6xl"
		>
			About Kizra
		</h1>
		<p class="mt-5 max-w-2xl text-lg leading-relaxed text-muted-foreground sm:text-xl">
			Kizra is an unofficial fork of the Zed editor. The facts below say what it is and how it stays current.
		</p>

		<dl class="mt-12 border-t border-border">
			{#each facts as fact (fact.term)}
				<div class="grid gap-2 border-b border-border py-6 sm:grid-cols-[13rem_1fr] sm:gap-8">
					<dt class="text-base font-semibold tracking-tight text-foreground">{fact.term}</dt>
					<dd class="max-w-2xl text-base leading-relaxed text-muted-foreground">{fact.text}</dd>
				</div>
			{/each}
		</dl>

		<div class="mt-10 flex flex-wrap items-center gap-4">
			<Button
				href={releasesUrl}
				target="_blank"
				rel="noopener noreferrer"
				size="lg"
				class="h-11 min-h-11 px-5 text-base"
			>
				<Download aria-hidden="true" />
				Download Kizra
			</Button>
			<Button href="/#changelog" variant="outline" size="lg" class="h-11 min-h-11 px-5 text-base">
				See what changed
			</Button>
		</div>
	</div>
</section>
