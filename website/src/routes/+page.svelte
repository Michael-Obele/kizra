<script lang="ts">
	import { onMount } from 'svelte';
	import type { PageProps } from './$types';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Download, ArrowRight, ShieldCheck, Plus } from '@lucide/svelte';

	let { data }: PageProps = $props();

	const releasesUrl = 'https://github.com/Michael-Obele/kizra/releases';

	const wrapClass = 'wrap';
	const h2Class = 'text-3xl font-bold tracking-[-0.02em] text-foreground sm:text-4xl';
	const proseClass = 'max-w-[72ch] leading-relaxed text-muted-foreground';

	type ChangeRow = {
		name: string;
		text: string;
		owner: string;
		evidence: string;
	};

	const changeRows: ChangeRow[] = [
		{
			name: 'Permission presets',
			text: 'Ask clears preset tool defaults. Allow All sets the global tool default. Autopilot allows tools except file deletion. Deny always wins. Turn presets off in the Kizra settings file.',
			owner: 'crates/fork',
			evidence:
				'crates/fork/src/permissions.rs · commits 58d71e5, 8313a47, 4ce46de · off switch: kizra-fork.json'
		},
		{
			name: 'A default theme you can read',
			text: 'Ayu Dark is the default theme. Comment colour was lifted until it passed contrast checks.',
			owner: 'theme',
			evidence:
				'assets/settings/default.json · commit 1e16a3b · One Dark avg contrast 3.89 to Ayu Dark 6.01 (WCAG text contrast, measured Dec 2026)'
		},
		{
			name: 'Skills without a size fight',
			text: 'The skill catalog budget rose from 50KB to 200KB, so installed skills stop getting dropped.',
			owner: 'skills',
			evidence: 'crates/agent_skills/agent_skills.rs · commit 47a03d7 · 50KB to 200KB catalog budget'
		},
		{
			name: 'Updates from this repo',
			text: 'The updater reads Kizra releases instead of the rate-limited API, retries failed checks, and picks the newest release by publish date.',
			owner: 'update',
			evidence:
				'crates/auto_update/src/auto_update.rs, crates/github_releases/src/releases.rs · commits c9f78af, 805c91f'
		},
		{
			name: 'The name is Kizra',
			text: 'Binary, app ids, icons, and product strings say Kizra. Real Zed service names stay Zed.',
			owner: 'identity',
			evidence:
				'crates/paths/src/paths.rs (APP_NAME), crates/cli · commits 0e7b665, 7669649 · app id dev.kizra.Kizra'
		}
	];

	let openIndex = $state(0);
	let rowsListEl = $state<HTMLElement | null>(null);

	function toggleRow(index: number) {
		openIndex = openIndex === index ? -1 : index;
	}

	onMount(() => {
		if (!rowsListEl) return;
		if (!window.matchMedia('(prefers-reduced-motion: no-preference)').matches) return;
		const list = rowsListEl;
		list.classList.add('rows-anim');
		const observer = new IntersectionObserver(
			(entries, obs) => {
				for (const entry of entries) {
					if (entry.isIntersecting) {
						list.classList.add('rows-in');
						obs.disconnect();
					}
				}
			},
			{ threshold: 0.15 }
		);
		observer.observe(list);
		return () => observer.disconnect();
	});

	const pinOneText = 'Permission presets live here. Ask, Allow All, Autopilot. Turn them off in settings.';
	const pinTwoText = 'One init call wires every fork feature.';

	const pinCircleClass =
		'ed-ask flex size-6 shrink-0 items-center justify-center rounded-full text-sm font-bold';
</script>

<svelte:head>
	<title>Kizra. An unofficial fork of the Zed editor</title>
	<meta
		name="description"
		content="Kizra is an unofficial fork of the Zed editor. It tracks stable Zed releases and merges them in by automated sync. Its own changes live in one crate, with a checked list of seams in upstream files, so upstream updates keep landing."
	/>
</svelte:head>

<!-- Opening -->
<section aria-labelledby="kizra-title">
	<div class="{wrapClass} pt-16 pb-4 sm:pt-24 sm:pb-0">
		<h1
			id="kizra-title"
			class="max-w-5xl text-5xl leading-[1.02] font-bold tracking-[-0.02em] text-balance text-foreground sm:text-6xl lg:text-7xl xl:text-[6rem]"
		>
			Zed, kept current. Changed in one place.
		</h1>
		<p class="mt-5 max-w-[65ch] text-lg leading-relaxed text-muted-foreground sm:text-xl">
			Kizra is an unofficial fork of the Zed editor. It tracks stable Zed releases and merges them in by
			automated sync. Its own changes live in one crate, with a checked list of seams in upstream files, so
			upstream updates keep landing.
		</p>
		<div class="mt-8 flex flex-wrap items-center gap-3">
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
			<Button href="#changelog" variant="outline" size="lg" class="h-11 min-h-11 px-5 text-base">
				Read the changelog
				<ArrowRight aria-hidden="true" />
			</Button>
		</div>

		<!-- Product artifact -->
		<figure class="relative mt-10 sm:mt-14">
			<div class="editor-window" aria-hidden="true">
				<div class="ed-chrome grid h-10 grid-cols-[auto_1fr_auto] items-center px-4">
					<span class="flex items-center gap-2">
						<span class="ed-dot-r size-3 rounded-full"></span>
						<span class="ed-dot-y size-3 rounded-full"></span>
						<span class="ed-dot-g size-3 rounded-full"></span>
					</span>
					<span class="truncate text-center text-xs">crates/fork/src/fork.rs</span>
					<span class="w-14"></span>
				</div>

				<div class="flex">
					<div class="ed-sidebar ed-border hidden w-40 shrink-0 border-r px-2 py-3 sm:block">
						<p class="px-2 text-[11px] ed-dim">crates/fork/src</p>
						<ul class="mt-2 space-y-0.5 text-[13px]">
							<li class="ed-row-active rounded px-2 py-1">fork.rs</li>
							<li class="rounded px-2 py-1 ed-dim">permissions.rs</li>
							<li class="rounded px-2 py-1 ed-dim">about.rs</li>
						</ul>
					</div>

					<div class="min-w-0 flex-1">
						<div class="ed-chrome ed-border flex h-9 items-stretch border-b px-2">
							<span class="ed-tab-active inline-flex items-center px-3 text-[13px]">fork.rs</span>
						</div>

						<div class="code-scroll min-h-[20rem] overflow-x-auto py-3 text-sm leading-[26px] lg:pr-52">
							<div class="flex min-h-[26px] items-start whitespace-pre-wrap sm:h-[26px] sm:items-center sm:whitespace-nowrap">
								<span class="ed-ln w-10 shrink-0 pr-3 text-right text-xs select-none">3</span>
								<span class="ed-com min-w-0 flex-1 [overflow-wrap:anywhere] sm:flex-none">//! Upstream files gain only named, budgeted seams that call into this crate.</span>
							</div>
							<div class="flex h-[26px] items-center whitespace-pre">
								<span class="w-10 shrink-0 pr-3"></span>
								<span class="ed-ln">…</span>
							</div>
							<div class="flex h-[26px] items-center whitespace-pre">
								<span class="ed-ln w-10 shrink-0 pr-3 text-right text-xs select-none">16</span>
								<span class="ed-kw">pub const</span><span class="ed-text"> FORK_NAME: &amp;</span><span
									class="ed-ty">str</span
								><span class="ed-text"> = </span><span class="ed-str">"Kizra"</span><span class="ed-text">;</span>
							</div>
							<div class="flex h-[26px] items-center whitespace-pre">
								<span class="w-10 shrink-0 pr-3"></span>
								<span class="ed-ln">…</span>
							</div>
							<div class="flex h-[26px] items-center whitespace-pre">
								<span class="ed-ln w-10 shrink-0 pr-3 text-right text-xs select-none">23</span>
								<span class="ed-kw">pub fn</span><span class="ed-text"> init(cx: &amp;mut </span><span
									class="ed-ty">App</span
								><span class="ed-text">) {'{'}</span>
							</div>
							<div class="flex h-[26px] items-center whitespace-pre">
								<span class="ed-ln w-10 shrink-0 pr-3 text-right text-xs select-none">24</span>
								<span class="ed-text">    permissions::init(cx);</span>
							</div>
							<div class="flex h-[26px] items-center whitespace-pre">
								<span class="ed-ln w-10 shrink-0 pr-3 text-right text-xs select-none">25</span>
								<span class="ed-text">}</span>
							</div>
						</div>
					</div>
				</div>

				<div class="ed-border flex h-14 items-center gap-3 border-t px-3">
					<span class="ed-input ed-border ed-dim flex h-9 flex-1 items-center rounded-md border px-3 text-sm">
						Ask for a change...
					</span>
					<span class="ed-ask inline-flex h-9 items-center gap-1.5 rounded-md px-3 text-sm font-semibold">
						<ShieldCheck class="size-4" />
						Ask
					</span>
				</div>
			</div>

			<div
				class="pin-label ed-text absolute top-[231px] right-3 hidden w-48 -translate-y-1/2 flex-row-reverse items-center gap-2 text-sm leading-snug lg:flex"
			>
				<span class="{pinCircleClass}">2</span>
				<p>{pinTwoText}</p>
			</div>
			<div class="pin-label ed-text absolute right-3 bottom-16 hidden w-48 flex-col items-end gap-2 text-sm leading-snug lg:flex">
				<p>{pinOneText}</p>
				<span class="{pinCircleClass}">1</span>
			</div>
		</figure>

		<ol class="mt-6 space-y-3 lg:hidden">
			<li class="flex items-start gap-3">
				<span class={pinCircleClass}>1</span>
				<p class="max-w-[65ch] text-sm leading-snug text-foreground">{pinOneText}</p>
			</li>
			<li class="flex items-start gap-3">
				<span class={pinCircleClass}>2</span>
				<p class="max-w-[65ch] text-sm leading-snug text-foreground">{pinTwoText}</p>
			</li>
		</ol>
	</div>
</section>

<!-- What we changed -->
<section aria-labelledby="changes-title">
	<div class="{wrapClass} pt-16 pb-4 sm:pt-24 sm:pb-0">
		<h2 id="changes-title" class={h2Class}>What we changed</h2>

		<div bind:this={rowsListEl} class="mt-8 border-b border-border sm:mt-12">
			{#each changeRows as row, i (row.name)}
				<div class="change-row border-t border-border" style="--i:{i}">
					<h3>
						<button
							id="change-btn-{i}"
							type="button"
							class={[
								'change-row-btn -mx-3 grid w-[calc(100%+1.5rem)] grid-cols-[minmax(0,1fr)_auto] gap-x-4 gap-y-2 rounded-md px-3 py-6 text-left md:grid-cols-[minmax(0,14rem)_minmax(0,1fr)_minmax(0,6.5rem)_auto] md:items-start md:gap-x-6',
								{ 'change-row-open': openIndex === i }
							]}
							aria-expanded={openIndex === i}
							aria-controls="change-panel-{i}"
							onclick={() => toggleRow(i)}
						>
							<span class="order-1 text-lg font-semibold tracking-tight text-foreground sm:text-xl">{row.name}</span>
							<span class="order-3 col-span-2 text-[0.95rem] leading-relaxed text-muted-foreground md:order-2 md:col-span-1">
								{row.text}
							</span>
							<span
								class="order-4 col-span-2 inline-flex w-fit items-center rounded-full border border-border bg-card px-2.5 py-0.5 font-mono text-[11px] font-medium text-pine md:order-3 md:col-span-1 md:justify-self-end"
							>
								{row.owner}
							</span>
							<span
								class={[
									'row-icon order-2 flex size-6 items-center justify-center text-foreground md:order-4',
									{ 'row-icon-open': openIndex === i }
								]}
								aria-hidden="true"
							>
								<Plus class="size-5" />
							</span>
						</button>
					</h3>
					<div
						id="change-panel-{i}"
						role="region"
						aria-labelledby="change-btn-{i}"
						class={['evidence-grid', { open: openIndex === i }]}
						inert={openIndex !== i}
					>
						<div class="evidence-inner">
							<p class="evidence-text pb-6 font-mono text-xs leading-relaxed text-muted-foreground md:ml-[15.5rem]">
								{row.evidence}
							</p>
						</div>
					</div>
				</div>
			{/each}
		</div>
	</div>
</section>

<!-- Forkable -->
<section aria-labelledby="forkable-title">
	<div class="{wrapClass} pt-16 pb-4 sm:pt-24 sm:pb-0">
		<h2 id="forkable-title" class={h2Class}>Kept forkable</h2>
		<p class="mt-5 max-w-[65ch] text-lg leading-relaxed text-foreground">
			Every upstream file Kizra touches is listed in fork/fork.toml with an owner, a line budget, and a reason.
			script/fork-check runs in CI and fails the build if the list drifts.
		</p>
		<p class="mt-6 flex flex-wrap items-center gap-x-3 font-mono text-sm text-muted-foreground">
			<span class="font-semibold text-foreground">61 seams</span>
			<span aria-hidden="true">·</span>
			<span>fork/fork.toml</span>
			<span aria-hidden="true">·</span>
			<span>script/fork-check</span>
		</p>
	</div>
</section>

<!-- Download -->
<section aria-labelledby="download-title">
	<div class="{wrapClass} pt-16 pb-4 sm:pt-24 sm:pb-0">
		<h2 id="download-title" class={h2Class}>Get Kizra</h2>

		<div class="mt-8 border-b border-border sm:mt-12">
			<div class="grid items-center gap-3 border-t border-border py-5 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] sm:gap-6">
				<p class="text-base font-semibold text-foreground">Linux x86_64</p>
				<p>
					<span
						class="inline-flex w-fit items-center rounded-full border border-pine/40 bg-pine/10 px-2.5 py-1 font-mono text-[11px] font-medium text-pine max-sm:text-xs"
					>
						Available
					</span>
				</p>
				<Button
					href={releasesUrl}
					target="_blank"
					rel="noopener noreferrer"
					size="lg"
					class="h-11 min-h-11 justify-self-start px-5 text-base sm:justify-self-end"
				>
					<Download aria-hidden="true" />
					Download Kizra
				</Button>
			</div>
			<div class="grid items-center gap-3 border-t border-border py-5 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] sm:gap-6">
				<p class="text-base font-semibold text-foreground">macOS</p>
				<p>
					<span
						class="inline-flex w-fit items-center rounded-full border border-border px-2.5 py-1 font-mono text-[11px] font-medium text-muted-foreground max-sm:text-xs"
					>
						In progress
					</span>
				</p>
				<span></span>
			</div>
			<div class="grid items-center gap-3 border-t border-border py-5 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] sm:gap-6">
				<p class="text-base font-semibold text-foreground">Windows</p>
				<p>
					<span
						class="inline-flex w-fit items-center rounded-full border border-border px-2.5 py-1 font-mono text-[11px] font-medium text-muted-foreground max-sm:text-xs"
					>
						In progress
					</span>
				</p>
				<span></span>
			</div>
		</div>
		<p class="mt-4 text-sm text-muted-foreground">Linux is the shipped platform today.</p>
	</div>
</section>

<!-- Changelog -->
<section id="changelog" aria-labelledby="changelog-title" class="scroll-mt-6">
	<div class="{wrapClass} pt-16 pb-16 sm:pt-24 sm:pb-20">
		<h2 id="changelog-title" class={h2Class}>Changelog</h2>
		<div class="mt-8 sm:mt-12">
			{#if data.changelogHtml}
				<article class="changelog">
					{@html data.changelogHtml}
				</article>
			{:else}
				<p class="text-muted-foreground">No changes recorded yet.</p>
			{/if}
		</div>
	</div>
</section>
