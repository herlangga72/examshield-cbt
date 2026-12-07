<script>
	import Modal from '../../shared/ui/Modal.svelte';

	/**
	 * @type {{
	 *   open: boolean,
	 *   onclose: () => void,
	 *   onsubmit: (pin: string) => Promise<void>
	 * }}
	 */
	let { open, onclose, onsubmit } = $props();

	let pin = $state('');
	let error = $state('');
	let loading = $state(false);

	$effect(() => {
		if (open) {
			pin = '';
			error = '';
			loading = false;
		}
	});

	/** @param {SubmitEvent} event */
	async function submit(event) {
		event.preventDefault();
		const value = pin.trim();
		if (!value) return;

		loading = true;
		error = '';
		try {
			await onsubmit(value);
		} catch (err) {
			error = err instanceof Error ? err.message : 'PIN Guru salah.';
		} finally {
			loading = false;
		}
	}
</script>

<Modal {open} {onclose} label="Konfirmasi Selesai Ujian">
	<div class="p-6 text-center">
		<div
			class="w-12 h-12 bg-rose-100 text-rose-700 rounded-full flex items-center justify-center mx-auto mb-3 text-xl"
		>
			<i class="fas fa-door-open"></i>
		</div>
		<h3 class="font-bold text-slate-800 text-base mb-1">Konfirmasi Selesai Ujian</h3>
		<p class="text-xs text-slate-500 mb-4">
			Minta pengawas/guru untuk memasukkan PIN verifikasi keluar.
		</p>

		<form onsubmit={submit} class="space-y-3">
			<input
				type="password"
				bind:value={pin}
				required
				autocomplete="off"
				placeholder="PIN Guru"
				class="w-full px-3 py-2.5 border border-slate-300 rounded-lg text-center font-mono tracking-widest text-base sm:text-sm focus:ring-2 focus:ring-rose-500 outline-none"
			/>
			{#if error}
				<p class="text-xs text-rose-600 font-medium">{error}</p>
			{/if}
			<div class="flex gap-2">
				<button
					type="button"
					onclick={onclose}
					disabled={loading}
					class="w-1/2 bg-slate-200 hover:bg-slate-300 text-slate-700 font-semibold py-2.5 min-h-11 rounded-lg text-xs disabled:opacity-60"
				>
					Kembali
				</button>
				<button
					type="submit"
					disabled={loading}
					class="w-1/2 bg-rose-600 hover:bg-rose-700 text-white font-semibold py-2.5 min-h-11 rounded-lg text-xs disabled:opacity-60"
				>
					{loading ? 'Memeriksa...' : 'Keluar Ujian'}
				</button>
			</div>
		</form>
	</div>
</Modal>
