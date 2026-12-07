<script>
	const RAW_BASE =
		'https://raw.githubusercontent.com/herlangga72/examshield-cbt/master/docs/handbook';

	const CHAPTERS = [
		{ id: 'index.md', label: 'Daftar Isi' },
		{ id: '01-arsitektur-monorepo.md', label: 'Bab 1: Arsitektur' },
		{ id: '02-siklus-ujian-dan-proctoring.md', label: 'Bab 2: Ujian & Proctoring' },
		{ id: '03-monitoring-dan-ruangan.md', label: 'Bab 3: Monitoring' },
		{ id: '04-keamanan-dan-operasional.md', label: 'Bab 4: Keamanan' }
	];

	let open = $state(false);
	let activeChapter = $state('index.md');
	let loading = $state(false);
	let error = $state('');
	let cache = $state(/** @type {Record<string, string>} */ ({}));

	/**
	 * Escape HTML entities before lightweight markdown formatting.
	 * @param {string} text
	 */
	function escapeHtml(text) {
		return text
			.replace(/&/g, '&amp;')
			.replace(/</g, '&lt;')
			.replace(/>/g, '&gt;');
	}

	/**
	 * Lightweight, XSS-safe markdown renderer for handbook chapters.
	 * @param {string} md
	 */
	function renderMarkdown(md) {
		const escaped = escapeHtml(md);
		return escaped
			.replace(/```[\w-]*\n([\s\S]*?)```/g, '<pre class="my-2 overflow-x-auto rounded bg-slate-900 p-3 text-xs text-slate-100"><code>$1</code></pre>')
			.replace(/^### (.*)$/gm, '<h3 class="mt-4 mb-1 text-base font-semibold text-slate-900">$1</h3>')
			.replace(/^## (.*)$/gm, '<h2 class="mt-5 mb-2 text-lg font-bold text-slate-900 border-b pb-1">$1</h2>')
			.replace(/^# (.*)$/gm, '<h1 class="mb-3 text-xl font-bold text-slate-900">$1</h1>')
			.replace(/\*\*(.*?)\*\*/g, '<strong>$1</strong>')
			.replace(/`([^`]+)`/g, '<code class="rounded bg-slate-100 px-1 py-0.5 text-xs text-slate-800">$1</code>')
			.replace(/^- (.*)$/gm, '<li class="ml-4 list-disc">$1</li>')
			.replace(/\n\n/g, '<br/><br/>');
	}

	/** @param {string} file */
	async function loadChapter(file) {
		activeChapter = file;
		if (cache[file]) return;

		loading = true;
		error = '';
		try {
			const res = await fetch(`${RAW_BASE}/${file}`);
			if (!res.ok) throw new Error(`HTTP ${res.status}`);
			const text = await res.text();
			cache = { ...cache, [file]: text };
		} catch (e) {
			error = `Gagal memuat ${file} dari GitHub (${e instanceof Error ? e.message : 'Network error'}). Pastikan sudah di-push ke branch master.`;
		} finally {
			loading = false;
		}
	}

	function openModal() {
		open = true;
		loadChapter(activeChapter);
	}
</script>

<button
	type="button"
	onclick={openModal}
	aria-label="Buka Buku Panduan"
	class="fixed right-4 bottom-4 z-40 flex items-center gap-2 rounded-full bg-slate-900 px-4 py-2.5 text-xs font-semibold text-white shadow-lg transition hover:bg-slate-700"
>
	<span>Panduan</span>
</button>

{#if open}
	<div
		class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
		role="dialog"
		aria-modal="true"
		aria-label="Buku Panduan ExamShield CBT"
	>
		<div class="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-xl bg-white shadow-2xl">
			<div class="flex shrink-0 items-center justify-between border-b px-5 py-3">
				<h2 class="text-sm font-bold text-slate-900">Buku Panduan — ExamShield CBT</h2>
				<button
					type="button"
					onclick={() => (open = false)}
					class="rounded px-2 py-1 text-xs font-medium text-slate-500 hover:bg-slate-100 hover:text-slate-800"
				>
					Tutup
				</button>
			</div>

			<div class="flex shrink-0 flex-wrap gap-1.5 border-b bg-slate-50 px-4 py-2.5">
				{#each CHAPTERS as ch}
					<button
						type="button"
						onclick={() => loadChapter(ch.id)}
						class="whitespace-nowrap rounded-md px-3 py-1.5 text-xs font-medium transition {activeChapter === ch.id
							? 'bg-slate-900 text-white'
							: 'text-slate-600 hover:bg-slate-200'}"
					>
						{ch.label}
					</button>
				{/each}
			</div>

			<div class="flex-1 overflow-y-auto p-5 text-sm leading-relaxed text-slate-700">
				{#if loading}
					<p class="text-slate-500">Memuat dokumentasi dari GitHub...</p>
				{:else if error}
					<p class="rounded bg-red-50 p-3 text-xs text-red-700">{error}</p>
				{:else if cache[activeChapter]}
					{@html renderMarkdown(cache[activeChapter])}
				{/if}
			</div>
		</div>
	</div>
{/if}
