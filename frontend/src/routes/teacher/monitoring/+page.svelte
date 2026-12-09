<script>
	import { onMount } from 'svelte';
	import { api } from '#lib/features/monitoring/teacher-api.js';
	import { formatDuration } from '#lib/features/exams/exam-timer.js';
	import { nextPollDelay, POLLING_POLICY } from '#lib/features/monitoring/polling.js';
	import { pollRevisionFeed, REVISION_PAGE_LIMIT } from '#lib/features/monitoring/revision-feed.js';
	import {
		ROOM_FILTER_ALL,
		ROOM_FILTER_UNASSIGNED,
		countAttemptsByRoom,
		filterAttemptsByRoom,
		listMonitoringRooms,
		normalizeExamRoom,
		parseRoomQueryParam,
		roomLabel
	} from '#lib/features/exams/exam-rooms.js';
	import ExtendTimeModal from '#lib/features/monitoring/ExtendTimeModal.svelte';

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
	/** Monotonic revision watermark from a fully drained snapshot or delta. */
	/** @type {number | null} */
	let revision = $state(null);
	let lastFullSync = 0;
	/** @type {ReturnType<typeof setTimeout> | null} */
	let pollTimer = null;
	// svelte-ignore state_referenced_locally
	let selectedRoom = $state(data.initialRoom || ROOM_FILTER_ALL);
	let pollFailures = 0;
	let mounted = false;
	const assignedRoom = $derived(
		data.user?.role === 'teacher' ? normalizeExamRoom(data.user?.assignedRoom) : ''
	);
	const isRoomLocked = $derived(Boolean(assignedRoom));
	const effectiveRoom = $derived(isRoomLocked ? assignedRoom : selectedRoom);
	const rooms = $derived(listMonitoringRooms(attempts));
	const roomCounts = $derived(countAttemptsByRoom(attempts));
	const unassignedCount = $derived(roomCounts[ROOM_FILTER_UNASSIGNED] || 0);
	const visibleAttempts = $derived(filterAttemptsByRoom(attempts, effectiveRoom));
	const activeCount = $derived(visibleAttempts.filter((attempt) => !isExpired(attempt)).length);
	const expiredCount = $derived(visibleAttempts.filter((attempt) => isExpired(attempt)).length);
	const lockedCount = $derived(visibleAttempts.filter((attempt) => isLocked(attempt)).length);
	const selectedRoomTitle = $derived(roomLabel(effectiveRoom));

	/** @param {string} room */
	function selectRoom(room) {
		if (isRoomLocked) return;
		selectedRoom = room;
		if (typeof window === 'undefined') return;
		const url = new URL(window.location.href);
		if (room === ROOM_FILTER_ALL) {
			url.searchParams.delete('room');
		} else {
			url.searchParams.set('room', room);
		}
		window.history.replaceState({}, '', url);
	}

	const OPEN_WINDOW_MS = 12 * 60 * 60 * 1000;

	/** @param {any} attempt @param {number} now */
	function isOpenAttempt(attempt, now) {
		if (attempt.status === 'active') return true;
		if (attempt.status !== 'expired') return false;
		const endedAt = Date.parse(attempt.endedAt || '') || Number(attempt.deadline) || 0;
		return endedAt >= now - OPEN_WINDOW_MS;
	}

	/** @param {any} attempt */
	function isExpired(attempt) {
		return attempt.status === 'expired' || Number(attempt.deadline) <= tick + clockOffset;
	}

	/** @param {any} attempt */
	function isLocked(attempt) {
		return !isExpired(attempt) && Boolean(attempt.locked);
	}

	/**
	 * A student page can lock itself on a strike the server deduplicated, so the
	 * server may report `locked:false` while the overlay is up. Any student with
	 * strikes still gets a release control, otherwise the overlay has no way out.
	 * @param {any} attempt
	 */
	function canRelease(attempt) {
		return !isExpired(attempt) && (Boolean(attempt.locked) || Number(attempt.strikes) > 0);
	}

	function pageHidden() {
		return typeof document !== 'undefined' && document.visibilityState === 'hidden';
	}

	function schedulePoll() {
		if (!mounted) return;
		if (pollTimer !== null) clearTimeout(pollTimer);
		// The unlock code rotates on every unlock, so a slow poll would leave the
		// panel showing a code that no longer works. A student with strikes is one
		// violation away from locking, so follow those closely too.
		const urgent = attempts.some(
			(attempt) => attempt.locked || Number(attempt.strikes) > 0
		);
		pollTimer = setTimeout(() => {
			pollTimer = null;
			void refresh();
		}, nextPollDelay({
			activeMs: urgent ? POLLING_POLICY.teacherLockedMs : POLLING_POLICY.teacherActiveMs,
			hiddenMs: POLLING_POLICY.teacherHiddenMs,
			hidden: pageHidden(),
			failures: pollFailures
		}));
	}

	/**
	 * Poll only what changed when possible. A full revision snapshot every
	 * minute repairs anything a delta might have missed and recovers from a
	 * reset database. The revision watermark advances only after every page of
	 * a snapshot or delta has been drained.
	 * @param {{ full?: boolean }} [options]
	 */
	async function refresh({ full = false } = {}) {
		if (loading) return;
		loading = true;

		try {
			const fullSnapshot = full || revision === null || Date.now() - lastFullSync >= 60000;
			const result = await pollRevisionFeed({
				request: (url) => api(url),
				current: attempts,
				revision,
				full: fullSnapshot,
				keep: isOpenAttempt,
				limit: REVISION_PAGE_LIMIT
			});

			attempts = result.attempts;
			revision = result.revision;
			if (fullSnapshot) lastFullSync = Date.now();

			clockOffset = result.serverNow - Date.now();
			lastUpdated = new Date();
			error = '';
			pollFailures = 0;
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal memuat sesi aktif.';
			pollFailures += 1;
		} finally {
			loading = false;
			schedulePoll();
		}
	}

	function refreshFull() {
		void refresh({ full: true });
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
			await refresh({ full: true });
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal mengakhiri sesi.';
		} finally {
			busyId = '';
		}
	}

	/** @param {any} attempt */
	async function releaseLock(attempt) {
		if (
			!confirm(
				`Buka kunci layar ${attempt.studentName}? Kode kunci lama langsung tidak berlaku dan kode baru akan dibuat.`
			)
		) {
			return;
		}

		busyId = attempt.id;
		error = '';
		notice = '';

		try {
			const payload = await api(
				`/api/attempts/${encodeURIComponent(attempt.id)}/teacher-unlock`,
				{ method: 'POST' }
			);
			const code = payload?.attempt?.unlockCode;
			notice = `Kunci ${attempt.studentName} dibuka.${code ? ` Kode baru: ${code}.` : ''}`;
			await refresh({ full: true });
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal membuka kunci.';
		} finally {
			busyId = '';
		}
	}

	/** @param {any} attempt */
	async function refreshCode(attempt) {
		busyId = attempt.id;
		error = '';
		notice = '';

		try {
			const payload = await api(
				`/api/attempts/${encodeURIComponent(attempt.id)}/unlock-code`,
				{ method: 'POST' }
			);
			const code = payload?.attempt?.unlockCode;
			notice = `Kode kunci ${attempt.studentName} diperbarui${code ? `: ${code}` : ''}.`;
			await refresh({ full: true });
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal memperbarui kode kunci.';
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
			await refresh({ full: true });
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
		mounted = true;
		const clock = setInterval(() => (tick = Date.now()), 1000);
		schedulePoll();

		function onVisibilityChange() {
			if (!pageHidden()) {
				pollFailures = 0;
				void refresh();
			} else {
				schedulePoll();
			}
		}

		function onPopState() {
			selectedRoom = parseRoomQueryParam(new URLSearchParams(window.location.search).get('room'));
		}

		document.addEventListener('visibilitychange', onVisibilityChange);
		window.addEventListener('popstate', onPopState);
		return () => {
			mounted = false;
			clearInterval(clock);
			if (pollTimer !== null) clearTimeout(pollTimer);
			document.removeEventListener('visibilitychange', onVisibilityChange);
			window.removeEventListener('popstate', onPopState);
		};
	});
</script>

<svelte:head>
	<title>
		{effectiveRoom === ROOM_FILTER_ALL ? 'Pengawasan' : `Pengawasan ${selectedRoomTitle}`} - ExamShield Teacher
	</title>
</svelte:head>

<div class="space-y-5">
	<div class="flex flex-wrap items-start justify-between gap-3">
		<div>
			<h1 class="text-xl sm:text-2xl font-bold text-slate-800">
				Pengawasan Langsung
				{#if effectiveRoom !== ROOM_FILTER_ALL}
					<span class="text-indigo-600">({selectedRoomTitle})</span>
				{/if}
			</h1>
			<p class="text-sm text-slate-500">
				{activeCount} sesi aktif{lockedCount > 0 ? `, ${lockedCount} terkunci` : ''}{expiredCount > 0
					? `, ${expiredCount} waktu habis`
					: ''}. Diperbarui otomatis, {POLLING_POLICY.teacherActiveMs / 1000} detik saat halaman aktif.
			</p>
		</div>
		<button
			onclick={refreshFull}
			disabled={loading}
			class="min-h-11 px-4 py-2 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white text-sm font-semibold disabled:opacity-60"
		>
			<i class="fas fa-rotate me-1 {loading ? 'fa-spin' : ''}"></i> Muat Ulang
		</button>
	</div>

	{#if isRoomLocked}
		<div
			class="bg-indigo-50 border border-indigo-200 rounded-xl px-4 py-3 flex items-center justify-between gap-2 text-xs text-indigo-800"
		>
			<div class="flex items-center gap-2 font-semibold">
				<i class="fas fa-door-open text-indigo-600"></i>
				<span>Dashboard Khusus {selectedRoomTitle}</span>
			</div>
			<span class="text-indigo-600">Ditugaskan oleh Superadmin</span>
		</div>
	{:else}
		<!-- Per-room monitoring dashboard selector -->
		<nav
			aria-label="Pilih dashboard ruang ujian"
			class="bg-white border border-slate-200 rounded-xl p-2 flex flex-wrap gap-1.5"
		>
			<button
				type="button"
				onclick={() => selectRoom(ROOM_FILTER_ALL)}
				aria-pressed={effectiveRoom === ROOM_FILTER_ALL}
				class="min-h-10 px-3 py-1.5 rounded-lg text-xs font-semibold transition inline-flex items-center gap-1.5 {effectiveRoom ===
				ROOM_FILTER_ALL
					? 'bg-indigo-600 text-white shadow-sm'
					: 'bg-slate-50 text-slate-700 hover:bg-slate-100'}"
			>
				<span>Semua Ruang</span>
				<span
					class="px-1.5 py-0.5 rounded-full text-[10px] font-bold {effectiveRoom === ROOM_FILTER_ALL
						? 'bg-indigo-500 text-white'
						: 'bg-slate-200 text-slate-700'}"
				>
					{attempts.length}
				</span>
			</button>

			{#each rooms as room (room)}
				{@const count = roomCounts[room] || 0}
				{@const active = effectiveRoom === room}
				<button
					type="button"
					onclick={() => selectRoom(room)}
					aria-pressed={active}
					class="min-h-10 px-3 py-1.5 rounded-lg text-xs font-semibold transition inline-flex items-center gap-1.5 {active
						? 'bg-indigo-600 text-white shadow-sm'
						: 'bg-slate-50 text-slate-700 hover:bg-slate-100'}"
				>
					<span>Ruang {room}</span>
					<span
						class="px-1.5 py-0.5 rounded-full text-[10px] font-bold {active
							? 'bg-indigo-500 text-white'
							: count > 0
								? 'bg-emerald-100 text-emerald-700'
								: 'bg-slate-200 text-slate-500'}"
					>
						{count}
					</span>
				</button>
			{/each}

			{#if unassignedCount > 0 || effectiveRoom === ROOM_FILTER_UNASSIGNED}
				{@const active = effectiveRoom === ROOM_FILTER_UNASSIGNED}
				<button
					type="button"
					onclick={() => selectRoom(ROOM_FILTER_UNASSIGNED)}
					aria-pressed={active}
					class="min-h-10 px-3 py-1.5 rounded-lg text-xs font-semibold transition inline-flex items-center gap-1.5 {active
						? 'bg-indigo-600 text-white shadow-sm'
						: 'bg-slate-50 text-slate-700 hover:bg-slate-100'}"
				>
					<span>Tanpa Ruang</span>
					<span
						class="px-1.5 py-0.5 rounded-full text-[10px] font-bold {active
							? 'bg-indigo-500 text-white'
							: 'bg-amber-100 text-amber-700'}"
					>
						{unassignedCount}
					</span>
				</button>
			{/if}
		</nav>
	{/if}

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

	{#if visibleAttempts.length === 0}
		<div class="bg-white border border-slate-200 rounded-xl p-10 text-center">
			<i class="fas fa-user-clock text-3xl text-slate-300 mb-3"></i>
			<p class="text-sm text-slate-500">
				{#if effectiveRoom === ROOM_FILTER_ALL}
					Belum ada siswa yang sedang mengerjakan. Halaman ini akan terisi otomatis.
				{:else}
					Belum ada siswa yang sedang mengerjakan di {selectedRoomTitle}. Halaman ini akan terisi otomatis.
				{/if}
			</p>
		</div>
	{:else}
		<!-- Mobile cards -->
		<div class="md:hidden space-y-2">
			{#each visibleAttempts as attempt (attempt.id)}
				{@const room = normalizeExamRoom(attempt.examRoom)}
				<div class="bg-white border border-slate-200 rounded-xl p-3 space-y-2">
					<div class="flex justify-between items-start gap-2">
						<div class="min-w-0">
							<p class="font-bold text-slate-800 text-sm truncate">{attempt.studentName}</p>
							<p class="text-xs text-slate-500">
								{attempt.nisn} &middot; {room ? `Ruang ${room}` : 'Tanpa Ruang'} &middot; {attempt.subject}
							</p>
						</div>
						<div class="text-right shrink-0">
							<span class="text-xs font-mono font-bold {remainingClass(attempt)}">
								{isExpired(attempt) ? 'Waktu Habis' : remaining(attempt)}
							</span>
							<p
								class="text-[10px] font-semibold {isExpired(attempt)
									? 'text-rose-600'
									: isLocked(attempt)
										? 'text-rose-600'
										: 'text-emerald-600'}"
							>
								{isExpired(attempt)
									? 'Perlu perpanjangan'
									: isLocked(attempt)
										? 'Terkunci'
										: 'Aktif'}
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
					{#if canRelease(attempt)}
						<div class="rounded-lg border border-rose-200 bg-rose-50 p-2.5 space-y-2">
							<div class="flex items-start justify-between gap-2">
								<div>
									<p class="text-[10px] font-bold uppercase tracking-wide text-rose-600">
										{isLocked(attempt) ? 'Kunci Layar Aktif' : 'Siswa Punya Strike'}
									</p>
									<p class="font-mono text-lg font-bold tracking-[0.25em] text-rose-800">
										{isLocked(attempt) ? (attempt.unlockCode ?? '------') : '------'}
									</p>
								</div>
								{#if isLocked(attempt)}
									<button
										onclick={() => refreshCode(attempt)}
										disabled={busyId === attempt.id}
										title="Ganti kode kunci"
										class="min-h-11 min-w-11 rounded-lg bg-white border border-rose-200 text-rose-700 hover:bg-rose-100 text-xs font-semibold disabled:opacity-50"
									>
										<i class="fas fa-rotate"></i>
									</button>
								{/if}
							</div>
							<button
								onclick={() => releaseLock(attempt)}
								disabled={busyId === attempt.id}
								class="w-full min-h-11 rounded-lg bg-rose-600 hover:bg-rose-700 text-white text-xs font-bold disabled:opacity-50"
							>
								<i class="fas fa-lock-open me-1"></i>
								{busyId === attempt.id ? 'Memproses...' : 'Buka Kunci Layar'}
							</button>
						</div>
					{/if}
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
						<th class="p-3">No. Peserta</th>
						<th class="p-3">Ruang</th>
						<th class="p-3">Mapel</th>
						<th class="p-3">Sisa Waktu</th>
						<th class="p-3">Status</th>
						<th class="p-3">Kode Kunci</th>
						<th class="p-3">Pelanggaran</th>
						<th class="p-3">Strike</th>
						<th class="p-3">Mulai</th>
						<th class="p-3 text-center">Aksi</th>
					</tr>
				</thead>
				<tbody class="divide-y divide-slate-200">
					{#each visibleAttempts as attempt (attempt.id)}
						{@const room = normalizeExamRoom(attempt.examRoom)}
						<tr class="hover:bg-slate-50">
							<td class="p-3 font-bold text-slate-800">{attempt.studentName}</td>
							<td class="p-3 font-mono">{attempt.nisn}</td>
							<td class="p-3">
								{#if room}
									<span class="px-2 py-1 rounded bg-indigo-50 text-indigo-700 font-semibold">
										Ruang {room}
									</span>
								{:else}
									<span class="text-slate-300">-</span>
								{/if}
							</td>
							<td class="p-3">{attempt.subject}</td>
							<td class="p-3 font-mono font-bold {remainingClass(attempt)}">
								{isExpired(attempt) ? 'Waktu Habis' : remaining(attempt)}
								{#if attempt.extensionCount > 0}
									<p class="text-[10px] font-sans font-semibold text-indigo-600">
										+{Math.round(attempt.extendedMs / 60000)} menit
									</p>
								{/if}
							</td>
							<td class="p-3">
								<span
									class="px-2 py-1 rounded font-semibold {isExpired(attempt)
										? 'bg-rose-50 text-rose-700'
										: isLocked(attempt)
											? 'bg-rose-50 text-rose-700'
											: 'bg-emerald-50 text-emerald-700'}"
								>
									{isExpired(attempt)
										? 'Waktu Habis'
										: isLocked(attempt)
											? 'Terkunci'
											: 'Aktif'}
								</span>
							</td>
							<td class="p-3">
								{#if isLocked(attempt)}
									<div class="flex items-center gap-1.5">
										<span class="font-mono font-bold tracking-widest text-rose-700">
											{attempt.unlockCode ?? '------'}
										</span>
										<button
											onclick={() => refreshCode(attempt)}
											disabled={busyId === attempt.id}
											title="Ganti kode kunci"
											class="min-h-11 min-w-11 rounded-lg bg-rose-50 hover:bg-rose-100 text-rose-700 font-semibold disabled:opacity-50"
										>
											<i class="fas fa-rotate"></i>
										</button>
									</div>
								{:else}
									<span class="text-slate-300">-</span>
								{/if}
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
									{#if canRelease(attempt)}
										<button
											onclick={() => releaseLock(attempt)}
											disabled={busyId === attempt.id}
											class="min-h-11 px-2 rounded-lg bg-rose-600 hover:bg-rose-700 text-white font-semibold disabled:opacity-50"
										>
											<i class="fas fa-lock-open me-1"></i> Buka Kunci
										</button>
									{/if}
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
