<script>
	/**
	 * @type {{
	 *   open: boolean,
	 *   title?: string,
	 *   reason: string,
	 *   allowForm?: boolean,
	 *   examUrl?: string,
	 *   onLeave: () => void
	 * }}
	 */
	let { open, title = 'SESI UJIAN BERAKHIR', reason, allowForm = false, examUrl = '', onLeave } =
		$props();

	function openForm() {
		if (examUrl) window.open(examUrl, '_blank', 'noopener');
	}
</script>

{#if open}
	<div
		id="examEndedOverlay"
		class="fixed inset-0 z-[70] bg-slate-950/95 text-white flex flex-col items-center justify-center p-4 sm:p-6 text-center overflow-y-auto"
		role="alertdialog"
		aria-modal="true"
		aria-label="Sesi ujian berakhir"
	>
		<div
			class="w-20 h-20 bg-indigo-600 text-white rounded-full flex items-center justify-center mb-4 text-3xl"
		>
			<i class="fas {allowForm ? 'fa-clock' : 'fa-flag-checkered'}"></i>
		</div>
		<h2 class="text-2xl font-bold mb-2">{title}</h2>
		<p class="text-sm text-slate-300 max-w-md mb-6">{reason}</p>

		<div class="w-full max-w-xs space-y-2">
			{#if allowForm && examUrl}
				<button
					onclick={openForm}
					class="w-full bg-emerald-600 hover:bg-emerald-500 text-white font-semibold py-3 min-h-11 rounded-lg text-sm transition"
				>
					<i class="fas fa-up-right-from-square me-2"></i> Buka Form Jawaban
				</button>
				<p class="text-[11px] text-slate-400">
					Kirim jawaban Anda melalui formulir yang terbuka. Jawaban yang sudah terkirim tetap
					tersimpan.
				</p>
			{/if}
			<button
				onclick={onLeave}
				class="w-full bg-slate-700 hover:bg-slate-600 text-white font-semibold py-3 min-h-11 rounded-lg text-sm transition"
			>
				<i class="fas fa-arrow-left me-2"></i> Kembali ke Portal
			</button>
		</div>
	</div>
{/if}
