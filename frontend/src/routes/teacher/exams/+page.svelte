<script>
	import { invalidateAll } from '$app/navigation';
	import { api } from '#lib/features/monitoring/teacher-api.js';

	let { data } = $props();

	let subject = $state('');
	// svelte-ignore state_referenced_locally
	let date = $state(data.today);
	let startTime = $state('07:00');
	let endTime = $state('16:00');
	let duration = $state(60);
	let pin = $state('');
	let url = $state('');
	let saving = $state(false);
	let error = $state('');
	let notice = $state('');
	let busyId = $state('');
	let shufflingAll = $state(false);

	/** @param {string} value */
	function hostOf(value) {
		if (!value) return 'Google Form global';
		try {
			return new URL(value).hostname;
		} catch {
			return value;
		}
	}

	/** @param {SubmitEvent} event */
	async function saveExam(event) {
		event.preventDefault();
		saving = true;
		error = '';
		notice = '';

		try {
			await api('/api/exams', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({
					subject,
					date,
					startTime,
					endTime,
					duration: Number(duration),
					pin,
					url
				})
			});
			notice = 'Jadwal ujian berhasil disimpan.';
			subject = '';
			pin = '';
			url = '';
			duration = 60;
			await invalidateAll();
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal menyimpan jadwal ujian.';
		} finally {
			saving = false;
		}
	}

	/** @param {any} exam */
	async function removeExam(exam) {
		if (!confirm(`Hapus jadwal ${exam.subject}?`)) return;
		busyId = exam.id;
		error = '';
		notice = '';

		try {
			await api(`/api/exams/${encodeURIComponent(exam.id)}`, { method: 'DELETE' });
			notice = 'Jadwal ujian dihapus.';
			await invalidateAll();
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal menghapus jadwal.';
		} finally {
			busyId = '';
		}
	}

	/** @param {string} id */
	async function shuffleOne(id) {
		busyId = id;
		error = '';
		notice = '';

		try {
			await api(`/api/exams/${encodeURIComponent(id)}/shuffle-pin`, { method: 'POST' });
			notice = 'PIN ujian berhasil diacak.';
			await invalidateAll();
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal mengacak PIN.';
		} finally {
			busyId = '';
		}
	}

	async function shuffleAll() {
		shufflingAll = true;
		error = '';
		notice = '';

		try {
			for (const exam of data.exams) {
				await api(`/api/exams/${encodeURIComponent(exam.id)}/shuffle-pin`, { method: 'POST' });
			}
			notice = `${data.exams.length} PIN ujian berhasil diacak.`;
			await invalidateAll();
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal mengacak semua PIN.';
		} finally {
			shufflingAll = false;
		}
	}
</script>

<svelte:head>
	<title>Jadwal Ujian - ExamShield Teacher</title>
</svelte:head>

<div class="space-y-5">
	<div>
		<h1 class="text-xl sm:text-2xl font-bold text-slate-800">Jadwal Ujian</h1>
		<p class="text-sm text-slate-500">Tambah, hapus, dan acak PIN jadwal ujian.</p>
	</div>

	{#if error}
		<div class="rounded-lg bg-rose-50 border border-rose-200 text-rose-700 text-sm font-medium p-3">
			{error}
		</div>
	{/if}
	{#if notice}
		<div class="rounded-lg bg-emerald-50 border border-emerald-200 text-emerald-700 text-sm font-medium p-3">
			{notice}
		</div>
	{/if}

	<form onsubmit={saveExam} class="bg-white rounded-xl border border-slate-200 p-4 sm:p-5 shadow-sm space-y-4">
		<h2 class="font-bold text-slate-800 text-sm flex items-center gap-2">
			<i class="fas fa-plus-circle text-indigo-600"></i> Tambah Jadwal Ujian
		</h2>

		<div class="grid grid-cols-1 md:grid-cols-3 gap-3">
			<div>
				<label for="formSubject" class="block text-xs font-semibold text-slate-600 mb-1"
					>Mata Pelajaran</label
				>
				<input
					type="text"
					id="formSubject"
					bind:value={subject}
					required
					placeholder="Matematika / Informatika"
					class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
				/>
			</div>

			<div>
				<label for="formDate" class="block text-xs font-semibold text-slate-600 mb-1"
					>Tanggal Pelaksanaan</label
				>
				<input
					type="date"
					id="formDate"
					bind:value={date}
					required
					class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
				/>
			</div>

			<div>
				<label for="formPin" class="block text-xs font-semibold text-slate-600 mb-1"
					>PIN Ujian (4-6 Digit)</label
				>
				<div class="flex gap-2">
					<input
						type="text"
						id="formPin"
						bind:value={pin}
						required
						maxlength="6"
						inputmode="numeric"
						placeholder="1234"
						class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm font-mono outline-none focus:ring-2 focus:ring-indigo-500"
					/>
					<button
						type="button"
						onclick={() => (pin = String(Math.floor(1000 + Math.random() * 9000)))}
						title="Acak PIN"
						aria-label="Acak PIN"
						class="shrink-0 w-11 min-h-11 bg-indigo-100 hover:bg-indigo-200 text-indigo-700 rounded-lg"
					>
						<i class="fas fa-shuffle"></i>
					</button>
				</div>
			</div>
		</div>

		<div class="grid grid-cols-1 md:grid-cols-3 gap-3">
			<div>
				<label for="formStartTime" class="block text-xs font-semibold text-slate-600 mb-1"
					>Jam Mulai</label
				>
				<input
					type="time"
					id="formStartTime"
					bind:value={startTime}
					required
					class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
				/>
			</div>
			<div>
				<label for="formEndTime" class="block text-xs font-semibold text-slate-600 mb-1"
					>Jam Selesai</label
				>
				<input
					type="time"
					id="formEndTime"
					bind:value={endTime}
					required
					class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
				/>
			</div>
			<div>
				<label for="formDuration" class="block text-xs font-semibold text-slate-600 mb-1"
					>Durasi Timer (Menit)</label
				>
				<input
					type="number"
					id="formDuration"
					bind:value={duration}
					required
					min="1"
					max="600"
					class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
				/>
			</div>
		</div>

		<div>
			<label for="formUrl" class="block text-xs font-semibold text-slate-600 mb-1">
				Link Google Form Soal
				<span class="font-normal text-slate-400">(kosongkan untuk URL global)</span>
			</label>
			<input
				type="url"
				id="formUrl"
				bind:value={url}
				placeholder="https://docs.google.com/forms/d/e/.../viewform"
				class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
			/>
			<p class="mt-1 text-[11px] text-slate-500">
				Pastikan Google Form tidak mewajibkan login Google (matikan <em>Limit to 1 response</em>,
				<em>Verified email</em>, dan pembatasan organisasi) agar bisa dimuat di iframe ujian.
			</p>
		</div>

		<button
			type="submit"
			disabled={saving}
			class="w-full sm:w-auto min-h-11 px-5 py-2.5 rounded-lg bg-emerald-600 hover:bg-emerald-700 text-white text-sm font-semibold disabled:opacity-60"
		>
			<i class="fas fa-save me-1"></i> {saving ? 'Menyimpan...' : 'Simpan Jadwal Ujian'}
		</button>
	</form>

	<section class="space-y-3">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<h2 class="font-bold text-slate-800 text-sm">Daftar Mata Pelajaran Aktif</h2>
			{#if data.exams.length > 0}
				<button
					onclick={shuffleAll}
					disabled={shufflingAll}
					class="min-h-11 px-3 py-2 rounded-lg bg-indigo-100 hover:bg-indigo-200 text-indigo-700 text-xs font-semibold disabled:opacity-60"
				>
					<i class="fas fa-shuffle me-1"></i>
					{shufflingAll ? 'Mengacak...' : 'Acak Semua PIN'}
				</button>
			{/if}
		</div>

		{#if data.exams.length === 0}
			<div class="bg-white border border-slate-200 rounded-xl p-8 text-center text-sm text-slate-500">
				Belum ada jadwal ujian.
			</div>
		{:else}
			<div class="md:hidden space-y-2">
				{#each data.exams as exam (exam.id)}
					<div class="bg-white border border-slate-200 rounded-xl p-3 space-y-2">
						<div class="flex justify-between items-start gap-2">
							<div class="min-w-0">
								<p class="font-bold text-slate-800 text-sm truncate">{exam.subject}</p>
								<p class="text-xs text-slate-500">
									{exam.date} &middot; {exam.startTime}-{exam.endTime} &middot; {exam.duration} mnt
								</p>
							</div>
							<span class="font-mono font-bold text-indigo-600 text-sm shrink-0">{exam.pin}</span>
						</div>
						<p class="text-xs text-slate-400 truncate">{hostOf(exam.url)}</p>
						<div class="flex gap-2">
							<button
								onclick={() => shuffleOne(exam.id)}
								disabled={busyId === exam.id || shufflingAll}
								class="flex-1 min-h-11 rounded-lg bg-indigo-50 hover:bg-indigo-100 text-indigo-700 text-xs font-semibold disabled:opacity-50"
							>
								<i class="fas fa-shuffle me-1"></i>
								{busyId === exam.id ? 'Mengacak...' : 'Acak PIN'}
							</button>
							<button
								onclick={() => removeExam(exam)}
								disabled={busyId === exam.id}
								class="min-h-11 px-3 rounded-lg bg-red-50 hover:bg-red-100 text-red-600 text-xs font-semibold disabled:opacity-50"
							>
								<i class="fas fa-trash me-1"></i> Hapus
							</button>
						</div>
					</div>
				{/each}
			</div>

			<div class="hidden md:block overflow-x-auto bg-white border border-slate-200 rounded-xl">
				<table class="w-full text-xs text-left text-slate-600">
					<thead class="bg-slate-100 uppercase text-[10px] text-slate-500 font-semibold border-b">
						<tr>
							<th class="p-3">Mapel</th>
							<th class="p-3">Tanggal</th>
							<th class="p-3">Waktu</th>
							<th class="p-3">Durasi</th>
							<th class="p-3">PIN</th>
							<th class="p-3">Form</th>
							<th class="p-3 text-center">Aksi</th>
						</tr>
					</thead>
					<tbody class="divide-y divide-slate-200">
						{#each data.exams as exam (exam.id)}
							<tr class="hover:bg-slate-50">
								<td class="p-3 font-bold text-slate-800">{exam.subject}</td>
								<td class="p-3">{exam.date}</td>
								<td class="p-3 font-mono">{exam.startTime} - {exam.endTime}</td>
								<td class="p-3">{exam.duration} mnt</td>
								<td class="p-3 font-mono font-bold text-indigo-600">{exam.pin}</td>
								<td class="p-3 text-slate-500 max-w-[160px] truncate">{hostOf(exam.url)}</td>
								<td class="p-3">
									<div class="flex items-center justify-center gap-2">
										<button
											onclick={() => shuffleOne(exam.id)}
											disabled={busyId === exam.id || shufflingAll}
											class="min-h-11 px-2 text-indigo-600 hover:text-indigo-800 font-semibold disabled:opacity-50"
										>
											<i class="fas fa-shuffle me-1"></i>
											{busyId === exam.id ? 'Mengacak...' : 'Acak PIN'}
										</button>
										<button
											onclick={() => removeExam(exam)}
											disabled={busyId === exam.id}
											class="min-h-11 px-2 text-red-600 hover:text-red-800 font-semibold disabled:opacity-50"
										>
											<i class="fas fa-trash me-1"></i> Hapus
										</button>
									</div>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}
	</section>
</div>
