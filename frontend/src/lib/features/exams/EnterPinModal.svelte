<script>
	import Modal from '../../shared/ui/Modal.svelte';

	/**
	 * @type {{
	 *   open: boolean,
	 *   subject: string,
	 *   onclose: () => void,
	 *   onsubmit: (pin: string) => Promise<void>
	 * }}
	 */
	let { open, subject, onclose, onsubmit } = $props();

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
			error = err instanceof Error ? err.message : 'PIN ujian salah.';
		} finally {
			loading = false;
		}
	}
</script>

<Modal {open} {onclose} label="Masukkan PIN Ujian">
	<div class="p-6 text-center">
		<div
			class="w-12 h-12 bg-indigo-100 text-indigo-700 rounded-full flex items-center justify-center mx-auto mb-3 text-xl"
		>
			<i class="fas fa-key"></i>
		</div>
		<h3 class="font-bold text-slate-800 text-base mb-1">{subject}</h3>
		<p class="text-xs text-slate-500 mb-3">Minta PIN token ujian kepada pengawas / guru</p>

		<div
			class="bg-amber-50 border border-amber-200 text-amber-900 p-2.5 rounded-lg text-left text-[11px] mb-4 space-y-1"
		>
			<div class="font-bold flex items-center gap-1">
				<i class="fas fa-mobile-screen-button"></i> Khusus Pengguna HP:
			</div>
			<div>
				Aktifkan fitur <strong>"Sematkan Aplikasi / Pin App"</strong> di HP Anda agar tombol Home/Back
				terkunci total selama ujian.
			</div>
		</div>

		<form onsubmit={submit} class="space-y-3">
			<input
				type="text"
				bind:value={pin}
				required
				maxlength="6"
				inputmode="numeric"
				autocomplete="off"
				placeholder="PIN 4-6 Digit"
				class="w-full px-3 py-2 border border-slate-300 rounded-lg text-center font-mono tracking-widest text-lg focus:ring-2 focus:ring-indigo-500 outline-none"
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
					Batal
				</button>
				<button
					type="submit"
					disabled={loading}
					class="w-1/2 bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-2.5 min-h-11 rounded-lg text-xs disabled:opacity-60"
				>
					{loading ? 'Memeriksa...' : 'Mulai Ujian'}
				</button>
			</div>
		</form>
	</div>
</Modal>
