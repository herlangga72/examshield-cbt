<script>
	import { invalidate } from '$app/navigation';
	import { onMount } from 'svelte';
	import { formatDuration } from '#lib/features/exams/exam-timer.js';
	import { nextPollDelay, POLLING_POLICY } from '#lib/features/monitoring/polling.js';

	let { data } = $props();

	const dashboard = $derived(data.dashboard);
	let refreshing = $state(false);
	let refreshError = $state('');
	// svelte-ignore state_referenced_locally
	let lastUpdated = $state(new Date(data.serverNow));
	// svelte-ignore state_referenced_locally
	let clockOffset = $state(data.serverNow - Date.now());
	let tick = $state(Date.now());
	/** @type {ReturnType<typeof setTimeout> | null} */
	let pollTimer = null;
	let failures = 0;
	let mounted = false;

	const cards = $derived([
		{
			label: 'Sesi Aktif',
			value: dashboard.stats.activeCount,
			icon: 'fa-user-clock',
			color: 'bg-emerald-600'
		},
		{
			label: 'Selesai Hari Ini',
			value: dashboard.stats.finishedToday,
			icon: 'fa-circle-check',
			color: 'bg-indigo-600'
		},
		{
			label: 'Waktu Habis',
			value: dashboard.stats.expiredCount,
			icon: 'fa-hourglass-end',
			color: 'bg-rose-600'
		},
		{
			label: 'Pelanggaran Hari Ini',
			value: dashboard.stats.violationsToday,
			icon: 'fa-triangle-exclamation',
			color: 'bg-amber-600'
		}
	]);

	/** @param {any} attempt */
	function remaining(attempt) {
		const now = tick + clockOffset;
		return Math.max(0, Math.ceil((Number(attempt.deadline) - now) / 1000));
	}

	/** @param {any} attempt */
	function timerText(attempt) {
		const seconds = remaining(attempt);
		return seconds > 0 ? formatDuration(seconds) : 'Waktu habis';
	}

	/** @param {string} kind */
	function kindLabel(kind) {
		/** @type {Record<string, string>} */
		const labels = {
			violation: 'Pelanggaran',
			reload: 'Muat Ulang',
			expired: 'Waktu Habis',
			extend: 'Tambah Waktu',
			unlock: 'Dibuka Guru',
			'unlock-code': 'Kode Kunci Diperbarui',
			exit: 'Keluar'
		};
		return labels[kind] ?? 'Aktivitas';
	}

	/** @param {string} kind */
	function kindBadge(kind) {
		/** @type {Record<string, string>} */
		const badges = {
			violation: 'bg-rose-50 text-rose-700',
			reload: 'bg-amber-50 text-amber-700',
			expired: 'bg-slate-100 text-slate-600',
			extend: 'bg-indigo-50 text-indigo-700',
			unlock: 'bg-emerald-50 text-emerald-700',
			'unlock-code': 'bg-sky-50 text-sky-700',
			exit: 'bg-slate-100 text-slate-600'
		};
		return badges[kind] ?? 'bg-slate-100 text-slate-600';
	}

	/** @param {string} state */
	function scheduleLabel(state) {
		if (state === 'running') return 'Berlangsung';
		if (state === 'upcoming') return 'Belum mulai';
		return 'Selesai';
	}

	/** @param {string} state */
	function scheduleBadge(state) {
		if (state === 'running') return 'bg-emerald-50 text-emerald-700';
		if (state === 'upcoming') return 'bg-indigo-50 text-indigo-700';
		return 'bg-slate-100 text-slate-600';
	}

	function pageHidden() {
		return typeof document !== 'undefined' && document.visibilityState === 'hidden';
	}

	function schedulePoll() {
		if (!mounted) return;
		if (pollTimer !== null) clearTimeout(pollTimer);
		pollTimer = setTimeout(() => {
			pollTimer = null;
			void refresh();
		}, nextPollDelay({
			activeMs: POLLING_POLICY.dashboardActiveMs,
			hiddenMs: POLLING_POLICY.dashboardHiddenMs,
			hidden: pageHidden(),
			failures
		}));
	}

	async function refresh() {
		if (refreshing) return;
		refreshing = true;

		try {
			// Only the dashboard load depends on this URL. The session read in the
			// teacher layout does not need to run on every poll, which halves the
			// requests each refresh sends.
			await invalidate('/api/teacher/dashboard');
			clockOffset = data.serverNow - Date.now();
			lastUpdated = new Date(data.serverNow);
			refreshError = '';
			failures = 0;
		} catch (error) {
			refreshError =
				error instanceof Error ? error.message : 'Gagal memperbarui ringkasan.';
			failures += 1;
		} finally {
			refreshing = false;
			schedulePoll();
		}
	}

	onMount(() => {
		mounted = true;
		const clock = setInterval(() => (tick = Date.now()), 1000);
		schedulePoll();

		function onVisibilityChange() {
			if (!pageHidden()) {
				failures = 0;
				void refresh();
			} else {
				schedulePoll();
			}
		}

		document.addEventListener('visibilitychange', onVisibilityChange);
		return () => {
			mounted = false;
			clearInterval(clock);
			if (pollTimer !== null) clearTimeout(pollTimer);
			document.removeEventListener('visibilitychange', onVisibilityChange);
		};
	});
</script>

<svelte:head>
	<title>Ringkasan Guru - ExamShield</title>
</svelte:head>

<div class="space-y-6">
	<div class="flex flex-wrap items-start justify-between gap-3">
		<div>
			<h1 class="text-xl sm:text-2xl font-bold text-slate-800">Ringkasan Pengawasan</h1>
			<p class="text-sm text-slate-500">
				Pantau sesi berjalan, siswa berisiko, dan progres ujian dari satu tempat.
			</p>
		</div>
		<div class="flex flex-wrap items-center gap-2">
			<span class="text-xs text-slate-500">
				Diperbarui {lastUpdated.toLocaleTimeString('id-ID')}
			</span>
			<button
				onclick={refresh}
				disabled={refreshing}
				class="min-h-11 px-4 py-2 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white text-sm font-semibold disabled:opacity-60"
			>
				<i class="fas fa-rotate me-1 {refreshing ? 'fa-spin' : ''}"></i> Muat Ulang
			</button>
		</div>
	</div>

	{#if refreshError}
		<div class="rounded-lg bg-rose-50 border border-rose-200 text-rose-700 text-sm font-medium p-3">
			{refreshError}
		</div>
	{/if}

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

	{#if dashboard.attentionAttempts.length > 0}
		<section class="bg-amber-50 border border-amber-200 rounded-xl p-4 shadow-sm">
			<div class="flex items-center justify-between gap-2 mb-3">
				<h2 class="font-bold text-amber-900 text-sm">
					<i class="fas fa-bell text-amber-600 me-1"></i> Perlu Perhatian
				</h2>
				<a
					href="/teacher/monitoring"
					class="text-xs font-semibold text-amber-800 hover:text-amber-950"
				>
					Buka Pengawasan
				</a>
			</div>
			<ul class="divide-y divide-amber-200">
				{#each dashboard.attentionAttempts as attempt (attempt.id)}
					<li class="py-2.5 flex flex-wrap items-center justify-between gap-2">
						<div class="min-w-0">
							<p class="text-sm font-bold text-slate-800 truncate">{attempt.studentName}</p>
							<p class="text-xs text-slate-600 truncate">
								NISN {attempt.nisn} &middot; {attempt.subject}
							</p>
						</div>
						<div class="flex flex-wrap items-center gap-1.5 text-[11px] font-semibold">
							<span class="px-2 py-1 rounded bg-rose-100 text-rose-700">
								{attempt.strikes} strike
							</span>
							<span class="px-2 py-1 rounded bg-amber-100 text-amber-800">
								{attempt.violations} pelanggaran
							</span>
							<span class="px-2 py-1 rounded bg-white text-slate-700 font-mono">
								{timerText(attempt)}
							</span>
						</div>
					</li>
				{/each}
			</ul>
		</section>
	{:else}
		<section class="rounded-xl border border-emerald-200 bg-emerald-50 p-4 text-sm text-emerald-800">
			<i class="fas fa-circle-check me-1"></i> Tidak ada siswa yang memerlukan perhatian saat ini.
		</section>
	{/if}

	<div class="grid grid-cols-1 xl:grid-cols-2 gap-4">
		<section class="bg-white rounded-xl border border-slate-200 p-4 shadow-sm">
			<div class="flex items-center justify-between gap-2 mb-3">
				<h2 class="font-bold text-slate-800 text-sm">
					<i class="fas fa-chart-column text-indigo-600 me-1"></i> Progres per Ujian
				</h2>
				<span class="text-xs font-semibold text-slate-500">
					{dashboard.stats.completionRate}% selesai hari ini
				</span>
			</div>

			{#if dashboard.examProgress.length === 0}
				<p class="text-sm text-slate-500 py-6 text-center">Belum ada ujian atau sesi hari ini.</p>
			{:else}
				<div class="space-y-3">
					{#each dashboard.examProgress as exam (exam.examId ?? exam.subject)}
						<div>
							<div class="flex items-start justify-between gap-2">
								<div class="min-w-0">
									<p class="text-sm font-semibold text-slate-800 truncate">
										{exam.subject}
										{#if exam.examMissing}
											<span class="ms-1 text-[10px] font-semibold text-rose-600">
												Mapel tidak ditemukan
											</span>
										{/if}
									</p>
									<p class="text-[11px] text-slate-500">
										{#if exam.date}
											{exam.date}{#if exam.startTime} &middot; {exam.startTime}-{exam.endTime}{/if}
										{:else}
											Jadwal tidak ditemukan
										{/if}
									</p>
								</div>
								<span class="text-xs font-bold text-slate-700 shrink-0">
									{exam.completionRate}%
								</span>
							</div>
							<div class="mt-1.5 h-2 rounded-full bg-slate-100 overflow-hidden">
								<div
									class="h-full rounded-full bg-indigo-600 transition-all"
									style="width: {exam.completionRate}%"
								></div>
							</div>
							<p class="mt-1 text-[11px] text-slate-500">
								{exam.active} aktif &middot; {exam.finished} selesai &middot; {exam.expired} waktu habis
								{#if exam.total === 0}
									&middot; belum ada peserta
								{/if}
							</p>
						</div>
					{/each}
				</div>
			{/if}
		</section>

		<section class="bg-white rounded-xl border border-slate-200 p-4 shadow-sm">
			<div class="flex items-center justify-between gap-2 mb-3">
				<h2 class="font-bold text-slate-800 text-sm">
					<i class="fas fa-calendar-day text-indigo-600 me-1"></i> Jadwal Hari Ini
				</h2>
				<a href="/teacher/exams" class="text-xs font-semibold text-indigo-600 hover:text-indigo-800">
					Kelola
				</a>
			</div>

			{#if dashboard.todayExams.length === 0}
				<p class="text-sm text-slate-500 py-6 text-center">Tidak ada ujian hari ini.</p>
			{:else}
				<ul class="divide-y divide-slate-100">
					{#each dashboard.todayExams as exam (exam.examId)}
						<li class="py-2.5 flex items-center justify-between gap-2">
							<div class="min-w-0">
								<p class="text-sm font-semibold text-slate-800 truncate">{exam.subject}</p>
								<p class="text-[11px] text-slate-500">
									{exam.startTime}-{exam.endTime} &middot; {exam.duration} menit
								</p>
							</div>
							<span class="text-[11px] px-2 py-1 rounded font-semibold shrink-0 {scheduleBadge(exam.state)}">
								{scheduleLabel(exam.state)}
							</span>
						</li>
					{/each}
				</ul>
			{/if}
		</section>
	</div>

	<div class="grid grid-cols-1 xl:grid-cols-2 gap-4">
		<section class="bg-white rounded-xl border border-slate-200 p-4 shadow-sm">
			<div class="flex items-center justify-between gap-2 mb-3">
				<h2 class="font-bold text-slate-800 text-sm">
					<i class="fas fa-desktop text-indigo-600 me-1"></i> Sesi Aktif
				</h2>
				<a href="/teacher/monitoring" class="text-xs font-semibold text-indigo-600 hover:text-indigo-800">
					Lihat semua
				</a>
			</div>

			{#if dashboard.activeAttempts.length === 0}
				<p class="text-sm text-slate-500 py-6 text-center">Belum ada siswa yang sedang mengerjakan.</p>
			{:else}
				<ul class="divide-y divide-slate-100">
					{#each dashboard.activeAttempts as attempt (attempt.id)}
						<li class="py-2.5 flex items-center justify-between gap-2">
							<div class="min-w-0">
								<p class="text-sm font-semibold text-slate-800 truncate">{attempt.studentName}</p>
								<p class="text-xs text-slate-500 truncate">
									{attempt.subject} &middot; NISN {attempt.nisn}
								</p>
							</div>
							<div class="text-right shrink-0">
								<p class="text-xs font-mono font-bold text-emerald-700">
									{timerText(attempt)}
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
					<i class="fas fa-clock-rotate-left text-amber-600 me-1"></i> Aktivitas Terbaru
				</h2>
				<a href="/teacher/violations" class="text-xs font-semibold text-indigo-600 hover:text-indigo-800">
					Lihat semua
				</a>
			</div>

			{#if dashboard.recentLogs.length === 0}
				<p class="text-sm text-slate-500 py-6 text-center">Belum ada aktivitas.</p>
			{:else}
				<ul class="divide-y divide-slate-100">
					{#each dashboard.recentLogs as log (log.id)}
						<li class="py-2.5">
							<div class="flex items-start justify-between gap-2">
								<div class="min-w-0">
									<p class="text-sm font-semibold text-slate-800 truncate">
										{log.studentName}
										<span class="text-slate-400 font-normal">({log.nisn})</span>
									</p>
									<p class="text-xs text-slate-600 truncate">
										{log.violationType || kindLabel(log.kind ?? '')} &middot; {log.subject}
									</p>
								</div>
								<span class="text-[10px] px-2 py-1 rounded font-semibold shrink-0 {kindBadge(log.kind ?? '')}">
									{kindLabel(log.kind ?? '')}
								</span>
							</div>
							<p class="text-[11px] text-slate-400">
								{log.timestamp || new Date(log.createdAt).toLocaleString('id-ID')}
							</p>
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
		<a
			href="/teacher/violations"
			class="min-h-11 px-4 py-2 rounded-lg bg-white border border-slate-300 hover:bg-slate-50 text-slate-700 text-sm font-semibold flex items-center gap-2"
		>
			<i class="fas fa-triangle-exclamation"></i> Lihat Pelanggaran
		</a>
	</div>
</div>
