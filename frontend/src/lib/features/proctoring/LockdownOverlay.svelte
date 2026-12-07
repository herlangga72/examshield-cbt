<script>
	/**
	 * @type {{ open: boolean, reason?: string, onUnlock: (pin: string) => Promise<void> }}
	 */
	let { open, reason = '', onUnlock } = $props();

	let pin = $state('');
	let error = $state('');
	let loading = $state(false);

	/** @param {SubmitEvent} event */
	async function submit(event) {
		event.preventDefault();
		const value = pin.trim();
		if (!value) return;

		loading = true;
		error = '';
		try {
			await onUnlock(value);
			pin = '';
		} catch (err) {
			error = err instanceof Error ? err.message : 'PIN Pembuka Kunci Salah!';
		} finally {
			loading = false;
		}
	}
</script>

{#if open}
	<div
		id="lockdownOverlay"
		class="fixed inset-0 bg-red-950/95 text-white flex flex-col items-center justify-center z-50 p-4 sm:p-6 text-center overflow-y-auto"
		role="alertdialog"
		aria-modal="true"
		aria-label="Ujian terkunci"
	>
		<div
			class="w-20 h-20 bg-red-600 text-white rounded-full flex items-center justify-center mb-4 text-3xl animate-bounce"
		>
			<i class="fas fa-lock"></i>
		</div>
		<h2 class="text-2xl font-bold mb-2">UJIAN TERKUNCI!</h2>
		<p class="text-sm text-red-200 max-w-md mb-6">
			{#if reason}
				<strong class="block text-white mb-1">{reason}</strong>
			{/if}
			Sistem mendeteksi bahwa Anda berpindah aplikasi, menekan tombol kembali, atau keluar dari
			halaman ujian. Minta <strong class="text-white">kode kunci terbaru</strong> kepada guru, atau
			tunggu guru membuka kunci dari panel pengawasan.
		</p>

		<form
			onsubmit={submit}
			class="bg-red-900/60 border border-red-700 p-4 rounded-xl max-w-xs w-full space-y-3"
		>
			<p class="text-xs font-semibold text-red-300 uppercase">Kode Kunci dari Guru</p>
			<input
				type="password"
				bind:value={pin}
				placeholder="6 Digit Kode Kunci"
				maxlength="6"
				inputmode="numeric"
				autocomplete="off"
				class="w-full px-3 py-2.5 bg-slate-900 border border-red-600 rounded text-center text-base sm:text-sm font-mono text-white outline-none"
			/>
			{#if error}
				<p class="text-xs text-amber-300 font-semibold">{error}</p>
			{/if}
			<button
				type="submit"
				disabled={loading}
				class="w-full bg-red-600 hover:bg-red-500 text-white font-semibold py-2.5 min-h-11 rounded text-xs transition disabled:opacity-60"
			>
				{loading ? 'Memeriksa...' : 'Buka Kunci Layar'}
			</button>
			<p class="text-[10px] text-red-300 leading-snug">
				Kode berubah setiap kali kunci dibuka atau diperbarui guru.
			</p>
		</form>
	</div>
{/if}
