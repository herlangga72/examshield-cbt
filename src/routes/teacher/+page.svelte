<script>
	let { data } = $props();

	const cards = $derived([
		{
			label: 'Siswa Mengerjakan',
			value: data.stats.activeCount,
			icon: 'fa-user-clock',
			color: 'bg-emerald-600'
		},
		{
			label: 'Jadwal Ujian',
			value: data.stats.examCount,
			icon: 'fa-calendar-days',
			color: 'bg-indigo-600'
		},
		{
			label: 'Pelanggaran Hari Ini',
			value: data.stats.violationsToday,
			icon: 'fa-triangle-exclamation',
			color: 'bg-amber-600'
		},
		{
			label: 'Total Sesi',
			value: data.stats.totalAttempts,
			icon: 'fa-list-check',
			color: 'bg-slate-700'
		}
	]);
</script>

<svelte:head>
	<title>Ringkasan Guru - ExamShield</title>
</svelte:head>

<div class="space-y-6">
	<div>
		<h1 class="text-xl sm:text-2xl font-bold text-slate-800">Ringkasan Pengawasan</h1>
		<p class="text-sm text-slate-500">
			Pantau sesi yang sedang berjalan dan pelanggaran terbaru dari satu tempat.
		</p>
	</div>

	<div class="grid grid-cols-2 lg:grid-cols-4 gap-3">
		{#each cards as card (card.label)}
			<div class="bg-white rounded-xl border border-slate-200 p-4 shadow-sm">
				<div class="flex items-center gap-2 mb-2">
					<span class="w-9 h-9 rounded-lg {card.color} text-white flex items-center justify-center">
						<i class="fas {card.icon}"></i>
					</span>
					<span class="text-xs font-semibold text-slate-500">{card.label}</span>
				</div>
				<p class="text-2xl font-bold text-slate-800">{card.value}</p>
			</div>
		{/each}
	</div>

	<div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
		<section class="bg-white rounded-xl border border-slate-200 p-4 shadow-sm">
			<div class="flex items-center justify-between gap-2 mb-3">
				<h2 class="font-bold text-slate-800 text-sm">
					<i class="fas fa-desktop text-indigo-600 me-1"></i> Sesi Aktif
				</h2>
				<a href="/teacher/monitoring" class="text-xs font-semibold text-indigo-600 hover:text-indigo-800">
					Lihat semua
				</a>
			</div>

			{#if data.activeAttempts.length === 0}
				<p class="text-sm text-slate-500 py-6 text-center">Belum ada siswa yang sedang mengerjakan.</p>
			{:else}
				<ul class="divide-y divide-slate-100">
					{#each data.activeAttempts as attempt (attempt.id)}
						<li class="py-2.5 flex items-center justify-between gap-2">
							<div class="min-w-0">
								<p class="text-sm font-semibold text-slate-800 truncate">{attempt.studentName}</p>
								<p class="text-xs text-slate-500 truncate">
									{attempt.subject} &middot; NISN {attempt.nisn}
								</p>
							</div>
							<div class="text-right shrink-0">
								<p class="text-xs font-mono font-bold text-emerald-700">
									{attempt.remainingSeconds}s
								</p>
								<p class="text-[11px] text-amber-600 font-semibold">
									{attempt.violations} pelanggaran
								</p>
							</div>
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		<section class="bg-white rounded-xl border border-slate-200 p-4 shadow-sm">
			<div class="flex items-center justify-between gap-2 mb-3">
				<h2 class="font-bold text-slate-800 text-sm">
					<i class="fas fa-clock-rotate-left text-amber-600 me-1"></i> Pelanggaran Terbaru
				</h2>
				<a href="/teacher/violations" class="text-xs font-semibold text-indigo-600 hover:text-indigo-800">
					Lihat semua
				</a>
			</div>

			{#if data.recentLogs.length === 0}
				<p class="text-sm text-slate-500 py-6 text-center">Belum ada catatan pelanggaran.</p>
			{:else}
				<ul class="divide-y divide-slate-100">
					{#each data.recentLogs as log, index (log.id ?? index)}
						<li class="py-2.5">
							<p class="text-sm font-semibold text-slate-800 truncate">
								{log.studentName} <span class="text-slate-400 font-normal">({log.nisn})</span>
							</p>
							<p class="text-xs text-rose-600 font-medium">{log.violationType}</p>
							<p class="text-[11px] text-slate-400">{log.timestamp}</p>
						</li>
					{/each}
				</ul>
			{/if}
		</section>
	</div>

	<div class="flex flex-wrap gap-2">
		<a
			href="/teacher/exams"
			class="min-h-11 px-4 py-2 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white text-sm font-semibold flex items-center gap-2"
		>
			<i class="fas fa-plus"></i> Kelola Jadwal Ujian
		</a>
		<a
			href="/teacher/monitoring"
			class="min-h-11 px-4 py-2 rounded-lg bg-white border border-slate-300 hover:bg-slate-50 text-slate-700 text-sm font-semibold flex items-center gap-2"
		>
			<i class="fas fa-desktop"></i> Buka Pengawasan
		</a>
	</div>
</div>
