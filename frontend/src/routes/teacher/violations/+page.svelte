<script>
	import { downloadCsv } from '#lib/features/monitoring/teacher-api.js';

	let { data } = $props();

	let search = $state('');
	let kindFilter = $state('all');
	let examFilter = $state('all');

	const kinds = [
		{ value: 'all', label: 'Semua Jenis', badge: '' },
		{ value: 'violation', label: 'Pelanggaran', badge: 'bg-rose-50 text-rose-700' },
		{ value: 'reload', label: 'Muat Ulang', badge: 'bg-amber-50 text-amber-700' },
		{ value: 'expired', label: 'Waktu Habis', badge: 'bg-slate-100 text-slate-600' },
		{ value: 'extend', label: 'Tambah Waktu', badge: 'bg-indigo-50 text-indigo-700' },
		{ value: 'unlock', label: 'Dibuka Guru', badge: 'bg-emerald-50 text-emerald-700' },
		{ value: 'unlock-code', label: 'Kode Kunci Diperbarui', badge: 'bg-sky-50 text-sky-700' },
		{ value: 'exit', label: 'Keluar', badge: 'bg-slate-100 text-slate-600' }
	];

	const exams = $derived(
		[...new Set(data.logs.map((log) => log.subject).filter(Boolean))].sort((a, b) =>
			String(a).localeCompare(String(b))
		)
	);

	const filtered = $derived(
		data.logs
			.slice()
			.sort((a, b) => String(b.createdAt || '').localeCompare(String(a.createdAt || '')))
			.filter((log) => {
				const kind = log.kind ?? 'violation';
				const query = search.trim().toLowerCase();
				const matchesSearch =
					!query ||
					String(log.studentName ?? '').toLowerCase().includes(query) ||
					String(log.nisn ?? '').toLowerCase().includes(query);
				const matchesKind = kindFilter === 'all' || kind === kindFilter;
				const matchesExam = examFilter === 'all' || log.subject === examFilter;
				return matchesSearch && matchesKind && matchesExam;
			})
	);

	/** @param {string} kind */
	function kindLabel(kind) {
		return kinds.find((entry) => entry.value === kind)?.label ?? 'Pelanggaran';
	}

	/** @param {string} kind */
	function kindBadge(kind) {
		return kinds.find((entry) => entry.value === kind && entry.value !== 'all')?.badge ?? 'bg-rose-50 text-rose-700';
	}

	function exportCsv() {
		downloadCsv(
			`pelanggaran-examshield-${new Date().toISOString().slice(0, 10)}.csv`,
			['Waktu', 'Nama', 'NISN', 'Mapel', 'Jenis', 'Keterangan'],
			filtered.map((log) => [
				log.timestamp,
				log.studentName,
				log.nisn,
				log.subject,
				kindLabel(log.kind ?? 'violation'),
				log.violationType ?? log.detail ?? ''
			])
		);
	}
</script>

<svelte:head>
	<title>Pelanggaran - ExamShield Teacher</title>
</svelte:head>

<div class="space-y-5">
	<div class="flex flex-wrap items-start justify-between gap-3">
		<div>
			<h1 class="text-xl sm:text-2xl font-bold text-slate-800">Catatan Pelanggaran</h1>
			<p class="text-sm text-slate-500">
				{filtered.length} dari {data.logs.length} catatan ditampilkan.
			</p>
			{#if data.truncated}
				<p class="text-xs text-amber-600 font-medium">
					Hanya {data.logLimit} catatan terbaru yang dimuat.
				</p>
			{/if}
		</div>
		<button
			onclick={exportCsv}
			disabled={filtered.length === 0}
			class="min-h-11 px-4 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-700 text-white text-sm font-semibold disabled:opacity-50"
		>
			<i class="fas fa-file-csv me-1"></i> Ekspor CSV
		</button>
	</div>

	<div class="bg-white border border-slate-200 rounded-xl p-3 grid grid-cols-1 sm:grid-cols-3 gap-2">
		<div>
			<label for="logSearch" class="block text-xs font-semibold text-slate-600 mb-1">Cari Siswa</label>
			<input
				type="search"
				id="logSearch"
				bind:value={search}
				placeholder="Nama atau NISN"
				class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
			/>
		</div>
		<div>
			<label for="logKind" class="block text-xs font-semibold text-slate-600 mb-1">Jenis Catatan</label>
			<select
				id="logKind"
				bind:value={kindFilter}
				class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
			>
				{#each kinds as entry (entry.value)}
					<option value={entry.value}>{entry.label}</option>
				{/each}
			</select>
		</div>
		<div>
			<label for="logExam" class="block text-xs font-semibold text-slate-600 mb-1">Mata Pelajaran</label>
			<select
				id="logExam"
				bind:value={examFilter}
				class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
			>
				<option value="all">Semua Mapel</option>
				{#each exams as exam (exam)}
					<option value={exam}>{exam}</option>
				{/each}
			</select>
		</div>
	</div>

	{#if filtered.length === 0}
		<div class="bg-white border border-slate-200 rounded-xl p-10 text-center">
			<i class="fas fa-check-circle text-3xl text-emerald-400 mb-3"></i>
			<p class="text-sm text-slate-500">Tidak ada catatan yang sesuai filter.</p>
		</div>
	{:else}
		<div class="md:hidden space-y-2">
			{#each filtered as log, index (log.id ?? index)}
				<div class="bg-white border border-slate-200 rounded-xl p-3 space-y-1">
					<div class="flex items-start justify-between gap-2">
						<div class="min-w-0">
							<p class="font-bold text-slate-800 text-sm truncate">{log.studentName}</p>
							<p class="text-xs text-slate-500">NISN {log.nisn} &middot; {log.subject}</p>
						</div>
						<span class="text-[11px] px-2 py-1 rounded {kindBadge(log.kind ?? 'violation')} shrink-0">
							{kindLabel(log.kind ?? 'violation')}
						</span>
					</div>
					<p class="text-xs text-slate-700">{log.violationType ?? log.detail ?? '-'}</p>
					<p class="text-[11px] text-slate-400 font-mono">{log.timestamp}</p>
				</div>
			{/each}
		</div>

		<div class="hidden md:block overflow-x-auto bg-white border border-slate-200 rounded-xl">
			<table class="w-full text-xs text-left text-slate-600">
				<thead class="bg-slate-100 uppercase text-[10px] text-slate-500 font-semibold border-b">
					<tr>
						<th class="p-3">Waktu</th>
						<th class="p-3">Siswa</th>
						<th class="p-3">NISN</th>
						<th class="p-3">Mapel</th>
						<th class="p-3">Jenis</th>
						<th class="p-3">Keterangan</th>
					</tr>
				</thead>
				<tbody class="divide-y divide-slate-200">
					{#each filtered as log, index (log.id ?? index)}
						<tr class="hover:bg-slate-50">
							<td class="p-3 font-mono text-[11px] text-slate-500">{log.timestamp}</td>
							<td class="p-3 font-bold text-slate-800">{log.studentName}</td>
							<td class="p-3 font-mono">{log.nisn}</td>
							<td class="p-3">{log.subject}</td>
							<td class="p-3">
								<span class="px-2 py-1 rounded {kindBadge(log.kind ?? 'violation')}">
									{kindLabel(log.kind ?? 'violation')}
								</span>
							</td>
							<td class="p-3">{log.violationType ?? log.detail ?? '-'}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</div>
