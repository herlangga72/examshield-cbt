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
		class="bg-slate-900 text-white p-2.5 sm:p-3 rounded-lg flex flex-col gap-2 sm:flex-row sm:flex-wrap sm:items-center sm:justify-between shadow-md"
	>
		<div class="flex items-center gap-2 min-w-0">
			<span
				class="bg-indigo-600 text-[10px] sm:text-xs px-2 sm:px-2.5 py-1 rounded font-semibold uppercase tracking-wider shrink-0"
				>MAPEL</span
			>
			<span class="text-sm font-semibold text-slate-200 truncate">{exam?.subject ?? ''}</span>
		</div>

		<div class="flex flex-wrap items-center justify-between gap-1.5 sm:justify-end sm:gap-3">
			<div
				class="flex items-center gap-1.5 text-amber-400 bg-slate-800 px-2 sm:px-3 py-1.5 rounded border border-slate-700 text-xs whitespace-nowrap"
				title="Jumlah pelanggaran"
			>
				<i class="fas fa-triangle-exclamation"></i>
				<span class="hidden sm:inline">Pelanggaran:</span>
				<strong class="text-white">{violationCount}</strong>
			</div>

			<div
				class="flex items-center gap-1.5 bg-emerald-600 text-white px-2 sm:px-3 py-1.5 rounded font-mono font-bold text-xs sm:text-sm shadow whitespace-nowrap"
			>
				<i class="fas fa-clock"></i>
				<span>{timerDisplay}</span>
			</div>

			{#if onRequestFullscreen}
				<button
					onclick={onRequestFullscreen}
					aria-label="Layar penuh"
					title="Layar penuh"
					class="w-11 h-11 min-h-11 min-w-11 shrink-0 bg-slate-700 hover:bg-slate-600 text-white rounded shadow transition flex items-center justify-center border border-slate-600"
				>
					<i class="fas fa-expand"></i>
				</button>
			{/if}

			<button
				onclick={onExit}
				class="bg-rose-600 hover:bg-rose-700 text-white font-semibold text-xs px-2.5 sm:px-3 min-h-11 py-2 rounded shadow transition flex items-center gap-1.5 border border-rose-500 shrink-0"
			>
				<i class="fas fa-right-from-bracket"></i>
				<span class="sm:hidden">Keluar</span>
				<span class="hidden sm:inline">Keluar Ujian</span>
			</button>
		</div>
	</div>

	<!-- Iframe Form Container -->
	<div
		class="relative flex-grow bg-white rounded-xl shadow-lg overflow-hidden border border-slate-300 min-h-[calc(100dvh-16rem)] sm:min-h-[550px]"
	>
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<iframe
			id="examIframe"
			title="Lembar soal ujian"
			src={iframeUrl}
			class="w-full h-full min-h-[calc(100dvh-16rem)] sm:min-h-[550px] border-none"
			allow="autoplay"
		></iframe>
	</div>
</section>
