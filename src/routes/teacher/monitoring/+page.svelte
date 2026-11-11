<script>
	import { onMount } from 'svelte';
	import { api } from '#lib/teacher-api.js';
	import { formatDuration } from '#lib/exam-timer.js';
	import ExtendTimeModal from '#lib/components/ExtendTimeModal.svelte';

	let { data } = $props();

	// svelte-ignore state_referenced_locally
	let attempts = $state(data.active);
	/** Server clock minus browser clock, so countdowns ignore clock skew. */
	// svelte-ignore state_referenced_locally
	let clockOffset = $state(data.serverNow - Date.now());
	let tick = $state(Date.now());
	let loading = $state(false);
	let error = $state('');
	let notice = $state('');
	let lastUpdated = $state(new Date());
	let busyId = $state('');
	/** @type {any | null} */
	let extendTarget = $state(null);
	const activeCount = $derived(attempts.filter((attempt) => attempt.status === 'active').length);
	const expiredCount = $derived(attempts.filter((attempt) => attempt.status === 'expired').length);

	async function refresh() {
		if (loading) return;
		loading = true;

		try {
			const payload = await api('/api/attempts?status=open&limit=200');
			attempts = payload.attempts;
			clockOffset = payload.serverNow - Date.now();
			lastUpdated = new Date();
			error = '';
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal memuat sesi aktif.';
		} finally {
			loading = false;
		}
	}

	/** @param {any} attempt */
	async function forceEnd(attempt) {
		if (
			!confirm(
				`Akhiri sesi ${attempt.studentName} (${attempt.subject})? Siswa tidak bisa melanjutkan sesi ini.`
			)
		) {
			return;
		}

		busyId = attempt.id;
		error = '';
		notice = '';

		try {
			await api(`/api/attempts/${encodeURIComponent(attempt.id)}/force-end`, {
				method: 'POST'
			});
			notice = `Sesi ${attempt.studentName} diakhiri.`;
			await refresh();
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal mengakhiri sesi.';
		} finally {
			busyId = '';
		}
	}

	/**
	 * @param {number} minutes
	 * @param {string} reason
	 */
	async function extendTime(minutes, reason) {
		if (!extendTarget) return;
		const target = extendTarget;
		busyId = target.id;
		error = '';
		notice = '';

		try {
			await api(`/api/attempts/${encodeURIComponent(target.id)}/extend`, {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ minutes, reason })
			});
			notice = `Waktu ${target.studentName} ditambah ${minutes} menit.`;
			extendTarget = null;
			await refresh();
		} finally {
			busyId = '';
		}
	}

	/** @param {any} attempt */
	function remaining(attempt) {
		const now = tick + clockOffset;
		return formatDuration(Math.max(0, Math.ceil((attempt.deadline - now) / 1000)));
	}

	/** @param {any} attempt */
	function remainingClass(attempt) {
		const seconds = Math.max(0, Math.ceil((attempt.deadline - (tick + clockOffset)) / 1000));
		if (seconds <= 0) return 'text-rose-600';
		if (seconds < 300) return 'text-amber-600';
		return 'text-emerald-700';
	}

	onMount(() => {
		const clock = setInterval(() => (tick = Date.now()), 1000);
		const poll = setInterval(refresh, 5000);
		return () => {
			clearInterval(clock);
			clearInterval(poll);
		};
	});
</script>

<svelte:head>
	<title>Pengawasan - ExamShield Teacher</title>
</svelte:head>

<div class="space-y-5">
	<div class="flex flex-wrap items-start justify-between gap-3">
		<div>
			<h1 class="text-xl sm:text-2xl font-bold text-slate-800">Pengawasan Langsung</h1>
			<p class="text-sm text-slate-500">
				{activeCount} sesi aktif{expiredCount > 0 ? `, ${expiredCount} waktu habis` : ''}. Diperbarui
				otomatis setiap 5 detik.
			</p>
		</div>
		<button
			onclick={refresh}
			disabled={loading}
			class="min-h-11 px-4 py-2 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white text-sm font-semibold disabled:opacity-60"
		>
			<i class="fas fa-rotate me-1 {loading ? 'fa-spin' : ''}"></i> Muat Ulang
		</button>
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

	<div class="text-xs text-slate-400">
		Terakhir diperbarui: {lastUpdated.toLocaleTimeString('id-ID')}
	</div>

	{#if attempts.length === 0}
		<div class="bg-white border border-slate-200 rounded-xl p-10 text-center">
			<i class="fas fa-user-clock text-3xl text-slate-300 mb-3"></i>
			<p class="text-sm text-slate-500">
				Belum ada siswa yang sedang mengerjakan. Halaman ini akan terisi otomatis.
			</p>
		</div>
	{:else}
		<!-- Mobile cards -->
		<div class="md:hidden space-y-2">
			{#each attempts as attempt (attempt.id)}
				<div class="bg-white border border-slate-200 rounded-xl p-3 space-y-2">
					<div class="flex justify-between items-start gap-2">
						<div class="min-w-0">
							<p class="font-bold text-slate-800 text-sm truncate">{attempt.studentName}</p>
							<p class="text-xs text-slate-500">NISN {attempt.nisn} &middot; {attempt.subject}</p>
						</div>
						<div class="text-right shrink-0">
							<span class="text-xs font-mono font-bold {remainingClass(attempt)}">
								{attempt.status === 'expired' ? 'Waktu Habis' : remaining(attempt)}
							</span>
							<p class="text-[10px] font-semibold {attempt.status === 'expired' ? 'text-rose-600' : 'text-emerald-600'}">
								{attempt.status === 'expired' ? 'Perlu perpanjangan' : 'Aktif'}
							</p>
						</div>
					</div>
					<div class="flex items-center gap-2 text-xs">
						<span class="px-2 py-1 rounded bg-amber-50 text-amber-700 font-semibold">
							{attempt.violations} pelanggaran
						</span>
						<span class="px-2 py-1 rounded bg-slate-100 text-slate-600">
							{attempt.strikes} strike
						</span>
						{#if attempt.extensionCount > 0}
							<span class="px-2 py-1 rounded bg-indigo-50 text-indigo-700 font-semibold">
								+{Math.round(attempt.extendedMs / 60000)} mnt
							</span>
						{/if}
					</div>
					<div class="flex gap-2">
						<button
							onclick={() => (extendTarget = attempt)}
							disabled={busyId === attempt.id}
							class="flex-1 min-h-11 rounded-lg bg-indigo-50 hover:bg-indigo-100 text-indigo-700 text-xs font-semibold disabled:opacity-50"
						>
							<i class="fas fa-clock me-1"></i> Tambah Waktu
						</button>
						<button
							onclick={() => forceEnd(attempt)}
							disabled={busyId === attempt.id}
							class="flex-1 min-h-11 rounded-lg bg-red-50 hover:bg-red-100 text-red-600 text-xs font-semibold disabled:opacity-50"
						>
							<i class="fas fa-stop me-1"></i>
							{busyId === attempt.id ? 'Memproses...' : 'Akhiri Sesi'}
						</button>
					</div>
				</div>
			{/each}
		</div>

		<!-- Desktop table -->
		<div class="hidden md:block overflow-x-auto bg-white border border-slate-200 rounded-xl">
			<table class="w-full text-xs text-left text-slate-600">
				<thead class="bg-slate-100 uppercase text-[10px] text-slate-500 font-semibold border-b">
					<tr>
						<th class="p-3">Siswa</th>
						<th class="p-3">NISN</th>
						<th class="p-3">Mapel</th>
						<th class="p-3">Sisa Waktu</th>
						<th class="p-3">Status</th>
						<th class="p-3">Pelanggaran</th>
						<th class="p-3">Strike</th>
						<th class="p-3">Mulai</th>
						<th class="p-3 text-center">Aksi</th>
					</tr>
				</thead>
				<tbody class="divide-y divide-slate-200">
					{#each attempts as attempt (attempt.id)}
						<tr class="hover:bg-slate-50">
							<td class="p-3 font-bold text-slate-800">{attempt.studentName}</td>
							<td class="p-3 font-mono">{attempt.nisn}</td>
							<td class="p-3">{attempt.subject}</td>
							<td class="p-3 font-mono font-bold {remainingClass(attempt)}">
								{attempt.status === 'expired' ? 'Waktu Habis' : remaining(attempt)}
								{#if attempt.extensionCount > 0}
									<p class="text-[10px] font-sans font-semibold text-indigo-600">
										+{Math.round(attempt.extendedMs / 60000)} menit
									</p>
								{/if}
							</td>
							<td class="p-3">
								<span
									class="px-2 py-1 rounded font-semibold {attempt.status === 'expired'
										? 'bg-rose-50 text-rose-700'
										: 'bg-emerald-50 text-emerald-700'}"
								>
									{attempt.status === 'expired' ? 'Waktu Habis' : 'Aktif'}
								</span>
							</td>
							<td class="p-3">
								<span class="px-2 py-1 rounded bg-amber-50 text-amber-700 font-semibold">
									{attempt.violations}
								</span>
							</td>
							<td class="p-3">{attempt.strikes}</td>
							<td class="p-3 font-mono text-[11px]">
								{new Date(attempt.startedAt).toLocaleTimeString('id-ID')}
							</td>
							<td class="p-3 text-center">
								<div class="flex items-center justify-center gap-1.5">
									<button
										onclick={() => (extendTarget = attempt)}
										disabled={busyId === attempt.id}
										class="min-h-11 px-2 rounded-lg bg-indigo-50 hover:bg-indigo-100 text-indigo-700 font-semibold disabled:opacity-50"
									>
										<i class="fas fa-clock me-1"></i> Waktu
									</button>
									<button
										onclick={() => forceEnd(attempt)}
										disabled={busyId === attempt.id}
										class="min-h-11 px-2 rounded-lg bg-red-50 hover:bg-red-100 text-red-600 font-semibold disabled:opacity-50"
									>
										<i class="fas fa-stop me-1"></i>
										{busyId === attempt.id ? 'Memproses...' : 'Akhiri'}
									</button>
								</div>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</div>

<ExtendTimeModal
	open={Boolean(extendTarget)}
	studentName={extendTarget?.studentName ?? ''}
	subject={extendTarget?.subject ?? ''}
	onclose={() => (extendTarget = null)}
	onsubmit={extendTime}
/>
