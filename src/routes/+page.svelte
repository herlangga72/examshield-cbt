<script>
	import { onMount } from 'svelte';
	import Header from '#lib/components/Header.svelte';
	import StudentLogin from '#lib/components/StudentLogin.svelte';
	import ExamSelect from '#lib/components/ExamSelect.svelte';
	import ExamArea from '#lib/components/ExamArea.svelte';
	import EnterPinModal from '#lib/components/EnterPinModal.svelte';
	import ExitExamModal from '#lib/components/ExitExamModal.svelte';
	import LockdownOverlay from '#lib/components/LockdownOverlay.svelte';
	import TeacherAuthModal from '#lib/components/TeacherAuthModal.svelte';
	import TeacherPanel from '#lib/components/TeacherPanel.svelte';
	import { createProctor } from '#lib/proctoring.js';

	let { data } = $props();

	/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, hasForm?:boolean }} PublicExam */

	/** @type {PublicExam[]} */
	// svelte-ignore state_referenced_locally
	let exams = $state(data.exams);
	// svelte-ignore state_referenced_locally
	let isTeacher = $state(data.isTeacher);
	// svelte-ignore state_referenced_locally
	let currentUser = $state(data.user);

	let student = $state({ name: '', nisn: '' });
	/** @type {'login' | 'select' | 'exam'} */
	let step = $state('login');

	/** @type {PublicExam | null} */
	let activeExam = $state(null);
	let examUrl = $state('');
	let violationCount = $state(0);
	let secondsLeft = $state(0);
	let isExamActive = $state(false);
	let noticeMessage = $state('');
	/** @type {'info' | 'warn' | 'danger'} */
	let noticeLevel = $state('warn');
	/** @type {ReturnType<typeof setTimeout> | null} */
	let noticeTimer = null;
	/** @type {any} */
	let wakeLock = null;
	/** @type {ReturnType<typeof setInterval> | null} */
	let timerInterval = null;
	/** Epoch ms when the exam timer hits zero. */
	let examDeadline = 0;
	let timeUpNotified = false;
	/** @type {ReturnType<typeof setTimeout> | null} */
	let fullscreenRetryTimer = null;
	/** @type {ReturnType<typeof createProctor> | null} */
	let proctor = null;

	// Modals
	let showPinModal = $state(false);
	/** @type {PublicExam | null} */
	let pinTarget = $state(null);
	let showExitModal = $state(false);
	let lockdown = $state(false);
	let lockdownReason = $state('');
	let showTeacherAuth = $state(false);
	let showTeacherPanel = $state(false);

	// Teacher panel data
	/** @type {any[]} */
	let teacherExams = $state([]);
	/** @type {any[]} */
	let teacherLogs = $state([]);
	let webhookUrl = $state('');
	let panelLoading = $state(false);

	let timerDisplay = $derived(
		isExamActive && secondsLeft <= 0 ? 'WAKTU HABIS' : formatDuration(secondsLeft)
	);

	/**
	 * @param {number} totalSeconds
	 */
	function formatDuration(totalSeconds) {
		const safe = Math.max(0, Math.floor(totalSeconds));
		const hrs = Math.floor(safe / 3600);
		const mins = Math.floor((safe % 3600) / 60);
		const secs = safe % 60;
		return `${String(hrs).padStart(2, '0')}:${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
	}

	/**
	 * Small fetch helper that throws the server's Indonesian error message.
	 * @param {string} url
	 * @param {RequestInit} [options]
	 */
	async function api(url, options = {}) {
		const response = await fetch(url, options);
		const payload = await response.json().catch(() => ({}));
		if (!response.ok) {
			const error = new Error(payload.message || 'Terjadi kesalahan pada server.');
			// @ts-ignore custom status for callers
			error.status = response.status;
			throw error;
		}
		return payload;
	}

	/**
	 * @param {any} exam
	 * @returns {PublicExam}
	 */
	function publicShape(exam) {
		return {
			id: exam.id,
			subject: exam.subject,
			date: exam.date,
			startTime: exam.startTime,
			endTime: exam.endTime,
			duration: exam.duration,
			hasForm: exam.hasForm
		};
	}

	async function refreshPublicExams() {
		try {
			const payload = await api('/api/exams');
			exams = (payload.exams || []).map(publicShape);
		} catch (error) {
			console.error('[examshield] Gagal memuat daftar ujian:', error);
		}
	}

	/** @param {{ name: string, nisn: string }} identity */
	function handleStudentLogin(identity) {
		student = identity;
		step = 'select';
		refreshPublicExams();
	}

	function logoutStudent() {
		student = { name: '', nisn: '' };
		step = 'login';
	}

	/** @param {PublicExam} exam */
	function selectExam(exam) {
		pinTarget = exam;
		showPinModal = true;
	}

	/** @param {string} pin */
	async function submitExamPin(pin) {
		const exam = pinTarget;
		if (!exam) return;

		const payload = await api(`/api/exams/${encodeURIComponent(exam.id)}/unlock`, {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ pin })
		});

		showPinModal = false;
		startExam(exam, payload.url);
	}

	/**
	 * @param {PublicExam} exam
	 * @param {string} url
	 */
	function startExam(exam, url) {
		activeExam = exam;
		examUrl = url;
		violationCount = 0;
		secondsLeft = Math.max(1, Number(exam.duration) || 0) * 60;
		isExamActive = true;
		step = 'exam';
		lockdown = false;
		lockdownReason = '';

		proctor?.arm();
		requestFullScreen();
		lockKeyboard();
		requestWakeLock();
		startTimer();
	}

	function startTimer() {
		clearTimer();
		examDeadline = Date.now() + Math.max(0, secondsLeft) * 1000;
		timeUpNotified = false;
		timerInterval = setInterval(syncTimer, 1000);
		syncTimer();
	}

	/**
	 * Recompute from the absolute deadline so a backgrounded phone cannot
	 * freeze the timer (setInterval is throttled while hidden).
	 */
	function syncTimer() {
		if (!isExamActive) return;
		secondsLeft = Math.max(0, Math.ceil((examDeadline - Date.now()) / 1000));

		if (secondsLeft <= 0 && !timeUpNotified) {
			timeUpNotified = true;
			clearTimer();
			showNotice('Waktu ujian telah habis. Silakan kirimkan jawaban Google Form Anda.', 'danger');
		}
	}

	function clearTimer() {
		if (timerInterval !== null) {
			clearInterval(timerInterval);
			timerInterval = null;
		}
	}

	function requestFullScreen() {
		try {
			const result = document.documentElement.requestFullscreen?.();
			if (result && typeof result.catch === 'function') result.catch(() => {});
		} catch {
			// Browsers may reject fullscreen without a user gesture; exam still runs.
		}
	}

	async function lockKeyboard() {
		try {
			const keyboard = /** @type {any} */ (navigator).keyboard;
			await keyboard?.lock?.([
				'Escape',
				'Tab',
				'AltLeft',
				'AltRight',
				'MetaLeft',
				'MetaRight'
			]);
		} catch {
			// Keyboard Lock API is optional (Chromium only).
		}
	}

	async function requestWakeLock() {
		try {
			const wakeLockApi = /** @type {any} */ (navigator).wakeLock;
			if (wakeLockApi) wakeLock = await wakeLockApi.request('screen');
		} catch {
			// Wake Lock API is optional.
		}
	}

	async function releaseLocks() {
		try {
			if (document.fullscreenElement) await document.exitFullscreen();
		} catch {
			// ignore
		}

		try {
			const keyboard = /** @type {any} */ (navigator).keyboard;
			keyboard?.unlock?.();
		} catch {
			// ignore
		}

		try {
			if (wakeLock) {
				await wakeLock.release();
				wakeLock = null;
			}
		} catch {
			// ignore
		}
	}

	function exitExamSession() {
		isExamActive = false;
		proctor?.disarm();
		clearTimer();
		examDeadline = 0;
		timeUpNotified = false;
		secondsLeft = 0;
		violationCount = 0;
		activeExam = null;
		examUrl = '';
		lockdown = false;
		lockdownReason = '';
		step = 'select';
		releaseLocks();
		showNotice('Anda berhasil keluar dari sesi ujian.', 'info');
	}

	/** @param {string} pin */
	async function confirmExitExam(pin) {
		await api('/api/exit', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ pin })
		});
		showExitModal = false;
		exitExamSession();
	}

	/** @param {string} pin */
	async function unlockExam(pin) {
		await api('/api/exit', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ pin })
		});
		lockdown = false;
		lockdownReason = '';
		proctor?.resume();
		proctor?.resetStrikes();
		requestFullScreen();
		lockKeyboard();
	}

	/**
	 * @param {string} message
	 * @param {'info' | 'warn' | 'danger'} [level]
	 */
	function showNotice(message, level = 'warn') {
		noticeMessage = message;
		noticeLevel = level;
		if (noticeTimer) clearTimeout(noticeTimer);
		noticeTimer = setTimeout(() => {
			noticeMessage = '';
			noticeTimer = null;
		}, 4000);
	}

	/** @param {string} reason */
	function onViolation(reason) {
		violationCount += 1;
		if (!student.name) return;

		fetch('/api/logs', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({
				studentName: student.name,
				nisn: student.nisn,
				subject: activeExam ? activeExam.subject : '-',
				violationType: reason,
				totalViolations: violationCount
			})
		}).catch((error) => console.error('[examshield] Gagal menyimpan pelanggaran:', error));
	}

	/** @param {string} reason */
	function onLockdown(reason) {
		lockdownReason = reason;
		lockdown = true;
		// While the overlay is up, a student tapping Back or switching apps must
		// not keep incrementing strikes or spamming the log.
		proctor?.suspend();
	}

	function onResume() {
		// Catch the timer up after the phone was backgrounded, and re-acquire
		// the wake lock (the OS releases it while the page is hidden).
		syncTimer();
		requestWakeLock();
	}

	function retryFullscreenSoon() {
		if (fullscreenRetryTimer) clearTimeout(fullscreenRetryTimer);
		fullscreenRetryTimer = setTimeout(() => {
			fullscreenRetryTimer = null;
			if (isExamActive && !document.fullscreenElement) requestFullScreen();
		}, 300);
	}

	/** Best-effort log when the page is closed or navigated away on a phone. */
	function sendExitBeacon() {
		if (!student.name) return;

		const body = JSON.stringify({
			studentName: student.name,
			nisn: student.nisn,
			subject: activeExam ? activeExam.subject : '-',
			violationType: 'Keluar dari halaman ujian (pindah aplikasi / menutup tab)',
			totalViolations: violationCount + 1
		});

		try {
			navigator.sendBeacon('/api/logs', new Blob([body], { type: 'application/json' }));
		} catch (error) {
			console.error('[examshield] Gagal mengirim log keluar halaman:', error);
		}
	}

	onMount(() => {
		proctor = createProctor({
			onViolation,
			onNotice: showNotice,
			onLockdown,
			onResume,
			onFullscreenLost: retryFullscreenSoon,
			onPageLeave: sendExitBeacon
		});
		proctor.start();

		return () => {
			proctor?.stop();
			proctor = null;
			if (noticeTimer) clearTimeout(noticeTimer);
			if (fullscreenRetryTimer) clearTimeout(fullscreenRetryTimer);
			clearTimer();
			releaseLocks();
		};
	});

	// ---------------------------------------------------------------------
	// Teacher mode
	// ---------------------------------------------------------------------

	async function openTeacher() {
		if (isTeacher) {
			await openTeacherPanel();
		} else {
			showTeacherAuth = true;
		}
	}

	/** @param {{ username: string, password: string }} credentials */
	async function handleTeacherLogin(credentials) {
		const payload = await api('/api/login', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify(credentials)
		});
		currentUser = payload.user;
		isTeacher = true;
		showTeacherAuth = false;
		await openTeacherPanel();
	}

	async function openTeacherPanel() {
		showTeacherPanel = true;
		panelLoading = true;
		try {
			const [examsPayload, logsPayload, settingsPayload] = await Promise.all([
				api('/api/exams'),
				api('/api/logs'),
				api('/api/settings')
			]);
			teacherExams = examsPayload.exams || [];
			teacherLogs = logsPayload.logs || [];
			webhookUrl = settingsPayload.settings?.webhookUrl || '';
		} catch (error) {
			// @ts-ignore custom status
			if (error.status === 401) {
				isTeacher = false;
				currentUser = null;
				showTeacherPanel = false;
				showTeacherAuth = true;
			} else {
				alert(error instanceof Error ? error.message : 'Gagal memuat panel guru.');
			}
		} finally {
			panelLoading = false;
		}
	}

	/** @param {any} exam */
	async function handleSaveExam(exam) {
		const created = await api('/api/exams', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify(exam)
		});
		teacherExams = [...teacherExams, created];
		exams = teacherExams.map(publicShape);
	}

	/** @param {string} id */
	async function handleDeleteExam(id) {
		await api(`/api/exams/${encodeURIComponent(id)}`, {
			method: 'DELETE',
			headers: { 'Content-Type': 'application/json' }
		});
		teacherExams = teacherExams.filter((exam) => exam.id !== id);
		exams = teacherExams.map(publicShape);
	}

	/** @param {string} id */
	async function handleShufflePin(id) {
		const payload = await api(`/api/exams/${encodeURIComponent(id)}/shuffle-pin`, {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' }
		});
		teacherExams = teacherExams.map((exam) => (exam.id === id ? payload.exam : exam));
		exams = teacherExams.map(publicShape);
		return payload.exam;
	}

	async function handleShuffleAllPins() {
		let updated = [...teacherExams];
		for (const exam of teacherExams) {
			const payload = await api(`/api/exams/${encodeURIComponent(exam.id)}/shuffle-pin`, {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' }
			});
			updated = updated.map((item) => (item.id === exam.id ? payload.exam : item));
		}
		teacherExams = updated;
		exams = updated.map(publicShape);
		return updated.length;
	}

	/** @param {string} url */
	async function handleSaveWebhook(url) {
		const payload = await api('/api/settings', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ webhookUrl: url })
		});
		webhookUrl = payload.settings?.webhookUrl || '';
	}

	function exportLogsToCSV() {
		if (teacherLogs.length === 0) {
			alert('Belum ada data pelanggaran untuk diunduh.');
			return;
		}

		/** @param {unknown} value */
		const quote = (value) => `"${String(value ?? '').replaceAll('"', '""')}"`;

		let csv = 'Waktu,Nama Siswa,NISN,Mata Pelajaran,Jenis Pelanggaran,Total Pelanggaran\n';
		for (const row of teacherLogs) {
			csv += `${quote(row.timestamp)},${quote(row.studentName)},${quote(row.nisn)},${quote(row.subject)},${quote(row.violationType)},${quote(row.totalViolations)}\n`;
		}

		const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' });
		const downloadUrl = URL.createObjectURL(blob);
		const link = document.createElement('a');
		link.href = downloadUrl;
		link.download = `Rekap_Pelanggaran_Ujian_${new Date().toISOString().slice(0, 10)}.csv`;
		link.click();
		URL.revokeObjectURL(downloadUrl);
	}

	async function handleTeacherLogout() {
		await api('/api/logout', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: '{}'
		});
		isTeacher = false;
		currentUser = null;
		showTeacherPanel = false;
		teacherExams = [];
		teacherLogs = [];
		webhookUrl = '';
	}
</script>

<svelte:head>
	<title>ExamShield - CBT Portal (Max-Lock Edition)</title>
</svelte:head>

<div class="bg-slate-100 min-h-screen text-slate-800 flex flex-col font-sans overflow-x-hidden">
	<Header {student} {isTeacher} onOpenTeacher={openTeacher} />

	<main class="flex-grow flex flex-col p-4 md:p-6 max-w-7xl mx-auto w-full relative">
		{#if step === 'login'}
			<StudentLogin onSubmit={handleStudentLogin} />
		{:else if step === 'select'}
			<ExamSelect {exams} onSelect={selectExam} onLogout={logoutStudent} />
		{:else if step === 'exam'}
			<ExamArea
				exam={activeExam}
				url={examUrl}
				{violationCount}
				{timerDisplay}
				onExit={() => (showExitModal = true)}
				onRequestFullscreen={requestFullScreen}
			/>
		{/if}
	</main>
</div>

{#if noticeMessage}
	<div
		class="fixed bottom-5 left-1/2 z-[80] w-[calc(100%-2rem)] max-w-md -translate-x-1/2 rounded-lg px-4 py-2.5 text-sm font-semibold text-white shadow-xl {noticeLevel === 'danger'
			? 'bg-rose-700'
			: noticeLevel === 'info'
				? 'bg-slate-700'
				: 'bg-amber-600'}"
		role="alert"
	>
		<i
			class="fas {noticeLevel === 'danger'
				? 'fa-triangle-exclamation'
				: noticeLevel === 'info'
					? 'fa-circle-info'
					: 'fa-ban'} mr-2"
		></i>{noticeMessage}
	</div>
{/if}

<EnterPinModal
	open={showPinModal}
	subject={pinTarget?.subject ?? ''}
	onclose={() => (showPinModal = false)}
	onsubmit={submitExamPin}
/>

<ExitExamModal
	open={showExitModal}
	onclose={() => (showExitModal = false)}
	onsubmit={confirmExitExam}
/>

<LockdownOverlay open={lockdown} reason={lockdownReason} onUnlock={unlockExam} />

<TeacherAuthModal
	open={showTeacherAuth}
	onclose={() => (showTeacherAuth = false)}
	onsubmit={handleTeacherLogin}
/>

<TeacherPanel
	open={showTeacherPanel}
	exams={teacherExams}
	logs={teacherLogs}
	{webhookUrl}
	role={currentUser?.role ?? null}
	loading={panelLoading}
	onClose={() => (showTeacherPanel = false)}
	onSaveExam={handleSaveExam}
	onDeleteExam={handleDeleteExam}
	onShufflePin={handleShufflePin}
	onShuffleAllPins={handleShuffleAllPins}
	onSaveWebhook={handleSaveWebhook}
	onExportLogs={exportLogsToCSV}
	onLogout={handleTeacherLogout}
/>
