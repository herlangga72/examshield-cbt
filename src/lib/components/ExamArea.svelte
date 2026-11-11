<script>
	/**
	 * @type {{
	 *   exam: { subject:string } | null,
	 *   url: string,
	 *   violationCount: number,
	 *   timerDisplay: string,
	 *   onExit: () => void,
	 *   onRequestFullscreen?: () => void
	 * }}
	 */
	let { exam, url, violationCount, timerDisplay, onExit, onRequestFullscreen } = $props();

	/**
	 * Google Forms needs ?embedded=true to render cleanly inside an iframe.
	 * @param {string} value
	 */
	function embedUrl(value) {
		if (!value) return 'about:blank';
		try {
			const parsed = new URL(value);
			if (parsed.hostname === 'docs.google.com' && parsed.pathname.startsWith('/forms/')) {
				parsed.searchParams.set('embedded', 'true');
			}
			return parsed.toString();
		} catch {
			return value;
		}
	}

	let iframeUrl = $derived(embedUrl(url));
</script>

<section id="stepExamArea" class="flex flex-col h-full flex-grow space-y-3">
	<!-- Status Bar Ujian -->
	<div
		class="bg-slate-900 text-white p-3 rounded-lg flex flex-wrap justify-between items-center gap-2 shadow-md"
	>
		<div class="flex items-center space-x-3">
			<span
				class="bg-indigo-600 text-xs px-2.5 py-1 rounded font-semibold uppercase tracking-wider"
				>MAPEL</span
			>
			<span class="text-sm font-semibold text-slate-200">{exam?.subject ?? ''}</span>
		</div>

		<div class="flex items-center space-x-3">
			<div
				class="flex items-center space-x-1.5 text-amber-400 bg-slate-800 px-3 py-1 rounded border border-slate-700 text-xs"
			>
				<i class="fas fa-triangle-exclamation"></i>
				<span>Pelanggaran: <strong class="text-white">{violationCount}</strong></span>
			</div>

			<div
				class="flex items-center space-x-2 bg-emerald-600 text-white px-3 py-1 rounded font-mono font-bold text-sm shadow"
			>
				<i class="fas fa-clock"></i>
				<span>{timerDisplay}</span>
			</div>

			{#if onRequestFullscreen}
				<button
					onclick={onRequestFullscreen}
					class="bg-slate-700 hover:bg-slate-600 text-white font-semibold text-xs px-3 py-1 rounded shadow transition flex items-center gap-1.5 border border-slate-600"
				>
					<i class="fas fa-expand"></i>
					<span class="hidden sm:inline">Layar Penuh</span>
				</button>
			{/if}

			<button
				onclick={onExit}
				class="bg-rose-600 hover:bg-rose-700 text-white font-semibold text-xs px-3 py-1 rounded shadow transition flex items-center gap-1.5 border border-rose-500"
			>
				<i class="fas fa-right-from-bracket"></i>
				<span>Keluar Ujian</span>
			</button>
		</div>
	</div>

	<!-- Iframe Form Container -->
	<div
		class="relative flex-grow bg-white rounded-xl shadow-lg overflow-hidden border border-slate-300 min-h-[550px]"
	>
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<iframe
			id="examIframe"
			title="Lembar soal ujian"
			src={iframeUrl}
			class="w-full h-full min-h-[550px] border-none"
			allow="autoplay"
		></iframe>
	</div>
</section>
