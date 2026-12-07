<script>
	import Modal from '../../shared/ui/Modal.svelte';

	/**
	 * @type {{
	 *   open: boolean,
	 *   studentName?: string,
	 *   subject?: string,
	 *   onclose: () => void,
	 *   onsubmit: (minutes: number, reason: string) => Promise<void>
	 * }}
	 */
	let { open, studentName = '', subject = '', onclose, onsubmit } = $props();

	const presets = [5, 10, 15, 30];
	let minutes = $state(10);
	let reason = $state('');
	let error = $state('');
	let loading = $state(false);

	$effect(() => {
		if (open) {
			minutes = 10;
			reason = '';
			error = '';
			loading = false;
		}
	});

	/** @param {SubmitEvent} event */
	async function submit(event) {
		event.preventDefault();
		const amount = Number(minutes);

		if (!Number.isInteger(amount) || amount < 1 || amount > 120) {
			error = 'Tambahan waktu harus antara 1 dan 120 menit.';
			return;
		}
		if (reason.trim().length < 5) {
			error = 'Alasan wajib diisi minimal 5 karakter.';
			return;
		}

		loading = true;
		error = '';
		try {
			await onsubmit(amount, reason.trim());
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal menambah waktu ujian.';
		} finally {
			loading = false;
		}
	}
</script>

<Modal {open} {onclose} label="Tambah Waktu Ujian" panelClass="max-w-md">
	<div class="p-5">
		<div class="flex items-start gap-3 mb-4">
			<div class="w-10 h-10 rounded-lg bg-indigo-100 text-indigo-700 flex items-center justify-center shrink-0">
				<i class="fas fa-clock"></i>
			</div>
			<div class="min-w-0">
				<h3 class="font-bold text-slate-800">Tambah Waktu Ujian</h3>
				<p class="text-xs text-slate-500 truncate">
					{studentName}{subject ? ` · ${subject}` : ''}
				</p>
			</div>
		</div>

		<form onsubmit={submit} class="space-y-3">
			<div>
				<label for="extendMinutes" class="block text-xs font-semibold text-slate-600 mb-1">
					Tambahan Waktu (Menit)
				</label>
				<div class="flex flex-wrap gap-1.5 mb-2">
					{#each presets as preset (preset)}
						<button
							type="button"
							onclick={() => (minutes = preset)}
							class="min-h-11 px-3 rounded-lg border text-xs font-semibold transition {minutes ===
							preset
								? 'bg-indigo-600 border-indigo-600 text-white'
								: 'bg-white border-slate-300 text-slate-700 hover:bg-slate-50'}"
						>
							+{preset} mnt
						</button>
					{/each}
				</div>
				<input
					id="extendMinutes"
					type="number"
					bind:value={minutes}
					min="1"
					max="120"
					required
					class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
				/>
			</div>

			<div>
				<label for="extendReason" class="block text-xs font-semibold text-slate-600 mb-1">
					Alasan Penambahan
				</label>
				<textarea
					id="extendReason"
					bind:value={reason}
					required
					maxlength="200"
					rows="3"
					placeholder="Contoh: gangguan jaringan saat siswa mengerjakan"
					class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500 resize-none"
				></textarea>
				<p class="text-[11px] text-slate-400 mt-1">{reason.trim().length}/200 karakter, minimal 5</p>
			</div>

			{#if error}
				<p class="text-xs text-rose-600 font-medium" role="alert">{error}</p>
			{/if}

			<div class="flex gap-2 pt-1">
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
					{loading ? 'Menyimpan...' : 'Tambah Waktu'}
				</button>
			</div>
		</form>
	</div>
</Modal>
