<script>
	import { onMount } from 'svelte';
	import Header from '#lib/shared/ui/Header.svelte';
	import AuthLayout from '#lib/features/auth/AuthLayout.svelte';
	import StudentLogin from '#lib/features/auth/StudentLogin.svelte';
	import ExamSelect from '#lib/features/exams/ExamSelect.svelte';
	import ExamArea from '#lib/features/exams/ExamArea.svelte';
	import EnterPinModal from '#lib/features/exams/EnterPinModal.svelte';
	import ExitExamModal from '#lib/features/exams/ExitExamModal.svelte';
	import LockdownOverlay from '#lib/features/proctoring/LockdownOverlay.svelte';
	import ExamEndedOverlay from '#lib/features/exams/ExamEndedOverlay.svelte';
	import { createProctor } from '#lib/features/proctoring/proctoring.js';
	import { FULL_RESYNC_BEATS, heartbeatBody } from '#lib/features/exams/heartbeat.js';
	import { formatDuration, secondsRemaining } from '#lib/features/exams/exam-timer.js';
	import { EXAM_POLICY } from '#lib/features/exams/exam-policy.js';
	import { nextPollDelay, POLLING_POLICY } from '#lib/features/monitoring/polling.js';
	import { ApiError, api } from '#lib/shared/api/client.js';
	import {
		SESSION_PHASE,
		canTransition,
		isActivePhase,
		isEndedPhase,
		isLockedPhase,
		stepForPhase
	} from '#lib/features/auth/session-phase.js';

	let { data } = $props();
	/** Epoch ms when this tab received its bootstrap payload. */
	const bootstrappedAt = Date.now();

	// svelte-ignore state_referenced_locally
	let policy = $state(data.policy ?? EXAM_POLICY);

	/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, hasForm?:boolean }} PublicExam */
	/** @typedef {{ id:string, examId:string, studentName:string, nisn:string, examRoom?:string, remainingSeconds:number, violations:number, strikes:number, unlockCount?:number }} ClientAttempt */

	const CLIENT_KEY = 'examshield:clientId';
	const ATTEMPT_KEY = 'examshield:attempt';

	/** @type {PublicExam[]} */
	// svelte-ignore state_referenced_locally
	let exams = $state(data.exams);

	let student = $state({ name: '', nisn: '', room: '' });
	/** @type {import('#lib/features/auth/session-phase.js').SessionPhase} */
	let phase = $state(SESSION_PHASE.LOGIN);
	const step = $derived(stepForPhase(phase));
	const isExamActive = $derived(isActivePhase(phase));
	const lockdown = $derived(isLockedPhase(phase));
	const ended = $derived(isEndedPhase(phase));

	/** @type {PublicExam | null} */
	let activeExam = $state(null);
	let examUrl = $state('');
	let violationCount = $state(0);
	let unlockCount = $state(0);
	let secondsLeft = $state(0);
	let extensionCount = $state(0);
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

	/** @type {string} */
	let clientId = '';
	/** @type {string} */
	let attemptId = '';

	// Modals
	let showPinModal = $state(false);
	/** @type {PublicExam | null} */
	let pinTarget = $state(null);
	let showExitModal = $state(false);
	let lockdownReason = $state('');
	let endedTitle = $state('SESI UJIAN BERAKHIR');
	let endedReason = $state('');
	let endedAllowForm = $state(false);
	/** @type {ReturnType<typeof setTimeout> | null} */
	let heartbeatTimer = null;
	let heartbeatBusy = false;
	let heartbeatFailures = 0;
	/** Beats since the last full status body. Reaching the cap forces a resync. */
	let beatsSinceSync = 0;

	/**
	 * @param {import('#lib/features/auth/session-phase.js').SessionPhase} next
	 */
	function setPhase(next) {
		if (!canTransition(phase, next)) {
			console.warn(`[examshield] Transisi fase tidak valid: ${phase} -> ${next}`);
			return false;
		}
		phase = next;
		return true;
	}

	let timerDisplay = $derived(
		isExamActive && secondsLeft <= 0 ? 'WAKTU HABIS' : formatDuration(secondsLeft)
	);

	/**
	 * Stable per-device id. It prevents a second device from taking over an
	 * active attempt without a teacher ending the first one.
	 */
	function getClientId() {
		if (clientId) return clientId;
		try {
			const saved = localStorage.getItem(CLIENT_KEY);
			if (saved && saved.length >= 8) {
				clientId = saved;
			} else {
				clientId = crypto.randomUUID();
				localStorage.setItem(CLIENT_KEY, clientId);
			}
		} catch {
			clientId = crypto.randomUUID();
		}
		return clientId;
	}

	/** @param {ClientAttempt} attempt */
	function storeAttempt(attempt) {
		try {
			localStorage.setItem(
				ATTEMPT_KEY,
				JSON.stringify({ id: attempt.id, examId: attempt.examId })
			);
		} catch {
			// Private mode can reject storage. The exam still works for this page.
		}
	}

	/** @returns {{ id?: string, examId?: string } | null} */
	function readStoredAttempt() {
		try {
			const raw = localStorage.getItem(ATTEMPT_KEY);
			if (!raw) return null;
			const parsed = JSON.parse(raw);
			return parsed && typeof parsed.id === 'string' ? parsed : null;
		} catch {
			return null;
		}
	}

	function clearStoredAttempt() {
		try {
			localStorage.removeItem(ATTEMPT_KEY);
		} catch {
			// ignore
		}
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

	/** @param {{ name: string, nisn: string, room: string }} identity */
	function handleStudentLogin(identity) {
		student = identity;
		setPhase(SESSION_PHASE.SELECT);
		// The page-load bootstrap is already fresh during the exam-start burst.
		// Only refetch when the tab has been open long enough for the list to age,
		// so logging in does not double every student's first request.
		if (Date.now() - bootstrappedAt > 60_000) void refreshPublicExams();
	}

	function logoutStudent() {
		student = { name: '', nisn: '', room: '' };
		setPhase(SESSION_PHASE.LOGIN);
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
			body: JSON.stringify({
				pin,
				studentName: student.name,
				nisn: student.nisn,
				examRoom: student.room,
				clientId: getClientId()
			})
		});

		showPinModal = false;
		startExam(payload.exam ?? exam, payload);
	}

	/**
	 * Start or restore an exam from a server attempt payload.
	 * @param {PublicExam} exam
	 * @param {any} payload
	 */
	function startExam(exam, payload) {
		activeExam = exam;
		examUrl = payload.url || '';
		attemptId = payload.attempt.id;
		violationCount = Number(payload.attempt.violations) || 0;
		unlockCount = Number(payload.attempt.unlockCount) || 0;
		extensionCount = Number(payload.attempt.extensionCount) || 0;
		secondsLeft = Math.max(0, Number(payload.attempt.remainingSeconds) || 0);
		lockdownReason = '';
		endedTitle = 'SESI UJIAN BERAKHIR';
		endedReason = '';
		endedAllowForm = false;
		if (!setPhase(SESSION_PHASE.RUNNING)) return;

		storeAttempt(payload.attempt);
		const strikes = Number(payload.attempt.strikes) || 0;
		proctor?.arm(strikes);
		requestFullScreen();
		lockKeyboard();
		requestWakeLock();
		startHeartbeat();
		startTimer();

		// A page reload must not clear a lockdown that the server already earned.
		if (strikes >= policy.strikesBeforeLockdown) {
			lockdownReason = `Batas pelanggaran tercapai (${strikes}/${policy.strikesBeforeLockdown}). Minta guru membuka kunci.`;
			setPhase(SESSION_PHASE.LOCKED);
			proctor?.suspend();
		}
	}

	function startTimer() {
		clearTimer();
		examDeadline = Date.now() + Math.max(0, secondsLeft) * 1000;
		timeUpNotified = false;
		timerInterval = setInterval(syncTimer, 1000);
		syncTimer();
	}

	/**
	 * Recompute from the absolute server deadline so a backgrounded phone
	 * cannot freeze the timer (setInterval is throttled while hidden).
	 */
	function syncTimer() {
		if (!isExamActive) return;
		secondsLeft = secondsRemaining(examDeadline);

		if (secondsLeft <= 0 && !timeUpNotified) {
			timeUpNotified = true;
			clearTimer();
			expireCurrentAttempt();
		}
	}

	function clearTimer() {
		if (timerInterval !== null) {
			clearInterval(timerInterval);
			timerInterval = null;
		}
	}

	function startHeartbeat() {
		stopHeartbeat();
		heartbeatFailures = 0;
		beatsSinceSync = 0;
		scheduleHeartbeat();
	}

	function stopHeartbeat() {
		if (heartbeatTimer !== null) {
			clearTimeout(heartbeatTimer);
			heartbeatTimer = null;
		}
	}

	function pageHidden() {
		return typeof document !== 'undefined' && document.visibilityState === 'hidden';
	}

	/**
	 * Self-scheduling heartbeat. Jitter avoids every student polling on the
	 * same second, hidden tabs poll less, and failures back off.
	 * @param {number} [delay]
	 */
	function scheduleHeartbeat(delay) {
		stopHeartbeat();
		if (!attemptId || !isExamActive) return;

		const wait =
			delay ??
			nextPollDelay({
				activeMs: POLLING_POLICY.examActiveMs,
				hiddenMs: POLLING_POLICY.examHiddenMs,
				hidden: pageHidden(),
				failures: heartbeatFailures
			});

		heartbeatTimer = setTimeout(() => {
			heartbeatTimer = null;
			void checkAttemptStatus();
		}, wait);
	}

	/**
	 * Ask the server whether this attempt is still active. This is how a
	 * teacher force-end or a server-side expiry reaches an already-open page.
	 */
	async function checkAttemptStatus() {
		stopHeartbeat();
		if (!attemptId || !isExamActive || heartbeatBusy) return;
		const checkedId = attemptId;
		heartbeatBusy = true;
		beatsSinceSync += 1;
		const fullSync = beatsSinceSync >= FULL_RESYNC_BEATS;
		if (fullSync) beatsSinceSync = 0;

		try {
			const payload = await api(
				`/api/attempts/${encodeURIComponent(checkedId)}/heartbeat`,
				{
					method: 'POST',
					headers: { 'Content-Type': 'application/json' },
					// Echo what this page already renders so an unchanged beat can
					// come back as an empty 204 instead of a 270-byte status body.
					// Every FULL_RESYNC_BEATS-th beat sends only the device id, which
					// forces a full body and re-anchors every field.
					body: JSON.stringify(
						heartbeatBody(
							{
								clientId: getClientId(),
								status: 'active',
								violations: violationCount,
								unlockCount,
								extensionCount,
								locked: phase === SESSION_PHASE.LOCKED,
								// Recomputed from the absolute deadline so a throttled
								// background tab still reports a current value.
								remainingSeconds: secondsRemaining(examDeadline)
							},
							fullSync
						)
					)
				}
			);

			if (!isExamActive || attemptId !== checkedId) return;
			heartbeatFailures = 0;
			// 204 (no change) and a body-less 200 both leave the local state alone.
			// A 200 that failed to arrive repeats on its own: the echo below still
			// describes the old state, so the next beat returns 200 again.
			if (!payload?.attempt) return;
			beatsSinceSync = 0;
			violationCount = Number(payload.attempt.violations) || violationCount;
			const latestUnlockCount = Number(payload.attempt.unlockCount) || 0;
			if (latestUnlockCount > unlockCount) {
				unlockCount = latestUnlockCount;
				if (phase === SESSION_PHASE.LOCKED) {
					resumeFromLockdown();
					showNotice('Guru telah membuka kunci layar. Ujian dilanjutkan.', 'info');
				}
			} else if (payload.attempt.locked && phase !== SESSION_PHASE.LOCKED) {
				// A server-side lock must suspend the proctor too, otherwise it keeps
				// counting violations behind the overlay.
				onLockdown('Layar dikunci oleh pengawas.');
			}
			const latestExtensions = Number(payload.attempt.extensionCount) || 0;
			if (latestExtensions > extensionCount) {
				extensionCount = latestExtensions;
				showNotice('Waktu ujian telah ditambah oleh guru.', 'info');
			}

			if (payload.attempt.status === 'finished') {
				finishExamSession({
					title: 'SESI DIHENTIKAN GURU',
					reason: payload.attempt.exitReason || 'Sesi ujian diakhiri oleh guru pengawas.',
					allowForm: false
				});
				return;
			}

			if (
				payload.attempt.status === 'expired' ||
				Number(payload.attempt.remainingSeconds) <= 0
			) {
				finishExamSession({
					title: 'WAKTU UJIAN HABIS',
					reason:
						'Waktu ujian telah habis. Silakan kirimkan jawaban Google Form Anda melalui tombol di bawah.',
					allowForm: true
				});
				return;
			}

			const remaining = Math.max(0, Number(payload.attempt.remainingSeconds) || 0);
			secondsLeft = remaining;
			examDeadline = Date.now() + remaining * 1000;
		} catch (error) {
			if (!isExamActive || attemptId !== checkedId) return;

			const status = error instanceof ApiError ? error.status : 0;
			const code = error instanceof ApiError ? error.code : '';
			let terminal = false;

			if (status === 409 && code === 'expired') {
				terminal = true;
				finishExamSession({
					title: 'WAKTU UJIAN HABIS',
					reason:
						'Waktu ujian telah habis. Silakan kirimkan jawaban Google Form Anda melalui tombol di bawah.',
					allowForm: true
				});
			} else if (status === 409 || status === 404 || status === 403) {
				terminal = true;
				finishExamSession({
					title: 'SESI UJIAN BERAKHIR',
					reason: 'Sesi ujian ini sudah berakhir. Silakan kembali ke portal.',
					allowForm: false
				});
			}

			if (!terminal) heartbeatFailures += 1;
		} finally {
			heartbeatBusy = false;
			scheduleHeartbeat();
		}
	}

	/**
	 * @param {{ title?: string, reason: string, allowForm?: boolean }} options
	 */
	function finishExamSession({
		title = 'SESI UJIAN BERAKHIR',
		reason,
		allowForm = false
	}) {
		if (phase === SESSION_PHASE.ENDED) return;

		endedTitle = title;
		endedReason = reason;
		endedAllowForm = allowForm && Boolean(examUrl);
		if (!setPhase(SESSION_PHASE.ENDED)) return;
		lockdownReason = '';

		proctor?.disarm();
		stopHeartbeat();
		clearTimer();
		clearStoredAttempt();
		attemptId = '';
		releaseLocks();
	}

	function expireCurrentAttempt() {
		const expiredId = attemptId;
		const deviceId = getClientId();

		finishExamSession({
			title: 'WAKTU UJIAN HABIS',
			reason:
				'Waktu ujian telah habis. Silakan kirimkan jawaban Google Form Anda melalui tombol di bawah.',
			allowForm: true
		});

		if (!expiredId) return;
		fetch(`/api/attempts/${encodeURIComponent(expiredId)}/heartbeat`, {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ clientId: deviceId })
		}).catch((error) =>
			console.error('[examshield] Gagal menandai sesi kedaluwarsa:', error)
		);
	}

	function leaveEndedExam() {
		endedTitle = 'SESI UJIAN BERAKHIR';
		endedReason = '';
		endedAllowForm = false;
		activeExam = null;
		examUrl = '';
		violationCount = 0;
		secondsLeft = 0;
		extensionCount = 0;
		examDeadline = 0;
		timeUpNotified = false;
		setPhase(SESSION_PHASE.SELECT);
		showNotice('Anda telah keluar dari sesi ujian.', 'info');
		void refreshPublicExams();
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
		clearStoredAttempt();
		attemptId = '';
		endedTitle = 'SESI UJIAN BERAKHIR';
		endedReason = '';
		endedAllowForm = false;
		proctor?.disarm();
		stopHeartbeat();
		clearTimer();
		examDeadline = 0;
		timeUpNotified = false;
		secondsLeft = 0;
		violationCount = 0;
		activeExam = null;
		examUrl = '';
		lockdownReason = '';
		setPhase(SESSION_PHASE.SELECT);
		releaseLocks();
		showNotice('Anda berhasil keluar dari sesi ujian.', 'info');
	}

	/** @param {string} pin */
	async function confirmExitExam(pin) {
		if (attemptId) {
			await api(`/api/attempts/${encodeURIComponent(attemptId)}/exit`, {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ pin, clientId: getClientId() })
			});
		}
		showExitModal = false;
		exitExamSession();
	}

	/** @param {string} pin */
	async function unlockExam(pin) {
		const payload = await api(`/api/attempts/${encodeURIComponent(attemptId)}/unlock`, {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ pin, clientId: getClientId() })
		});
		unlockCount = Number(payload.attempt?.unlockCount) || unlockCount;
		resumeFromLockdown();
	}

	function resumeFromLockdown() {
		lockdownReason = '';
		setPhase(SESSION_PHASE.RUNNING);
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
		if (!attemptId) return;

		fetch(`/api/attempts/${encodeURIComponent(attemptId)}/violations`, {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ clientId: getClientId(), reason })
		})
			.then(async (response) => {
				const payload = await response.json().catch(() => ({}));
				if (typeof payload.violations === 'number') violationCount = payload.violations;
				// The server deduplicates a repeated reason, so adopt its strike count
				// instead of trusting the local tally. Without this the overlay can
				// lock on a strike the teacher panel never sees.
				if (typeof payload.strikes === 'number') proctor?.syncStrikes(payload.strikes);
				if (payload.shouldLock && phase === SESSION_PHASE.RUNNING) onLockdown(reason);
				if (payload.expired || response.status === 409) {
					showNotice('Sesi ujian sudah berakhir. Silakan keluar dengan PIN guru.', 'danger');
				}
			})
			.catch((error) => console.error('[examshield] Gagal menyimpan pelanggaran:', error));
	}

	/** @param {string} reason */
	function onLockdown(reason) {
		if (phase !== SESSION_PHASE.RUNNING) return;
		lockdownReason = reason;
		setPhase(SESSION_PHASE.LOCKED);
		// While the overlay is up, a student tapping Back or switching apps must
		// not keep incrementing strikes or spamming the log.
		proctor?.suspend();
	}

	function onResume() {
		// Catch the timer up after the phone was backgrounded, and re-acquire
		// the wake lock (the OS releases it while the page is hidden).
		syncTimer();
		requestWakeLock();
		void checkAttemptStatus();
	}

	function retryFullscreenSoon() {
		if (fullscreenRetryTimer) clearTimeout(fullscreenRetryTimer);
		fullscreenRetryTimer = setTimeout(() => {
			fullscreenRetryTimer = null;
			if (isExamActive && !document.fullscreenElement) requestFullScreen();
		}, 300);
	}

	function onVisibilityChange() {
		if (!isExamActive) return;
		if (pageHidden()) {
			scheduleHeartbeat();
			return;
		}

		// Returning to the exam is a good moment to reconcile immediately.
		heartbeatFailures = 0;
		void checkAttemptStatus();
	}

	/**
	 * A dropped connection can leave the heartbeat in a backoff wait. When the
	 * network comes back, retry right away instead of waiting for the cap.
	 */
	function onNetworkOnline() {
		if (!isExamActive || !attemptId) return;
		heartbeatFailures = 0;
		void checkAttemptStatus();
	}

	/** Best-effort log when the page is closed or navigated away on a phone. */
	function sendExitBeacon() {
		if (!attemptId) return;

		const body = JSON.stringify({
			clientId: getClientId(),
			reason: 'Keluar dari halaman ujian (pindah aplikasi / menutup tab)'
		});

		try {
			navigator.sendBeacon(
				`/api/attempts/${encodeURIComponent(attemptId)}/violations`,
				new Blob([body], { type: 'application/json' })
			);
		} catch (error) {
			console.error('[examshield] Gagal mengirim log keluar halaman:', error);
		}
	}

	/**
	 * Restore an active server attempt after a reload. The server deadline and
	 * strike count are authoritative, so refreshing does not reset anything.
	 */
	async function tryResumeAttempt() {
		const saved = readStoredAttempt();
		if (!saved?.id) return;

		try {
			const payload = await api(`/api/attempts/${encodeURIComponent(saved.id)}/resume`, {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ clientId: getClientId() })
			});

			student = {
				name: payload.attempt.studentName,
				nisn: payload.attempt.nisn,
				room: payload.attempt.examRoom || ''
			};
			startExam(payload.exam, payload);

			if (payload.attempt.remainingSeconds <= 0) {
				showNotice('Waktu ujian telah habis. Silakan kirimkan jawaban Google Form Anda.', 'danger');
			}
		} catch (error) {
			clearStoredAttempt();
			if (error instanceof ApiError && error.code === 'expired') {
				showNotice('Waktu ujian sudah habis. Sesi tidak dapat dilanjutkan.', 'danger');
			}
			console.warn('[examshield] Sesi lama tidak dapat dilanjutkan:', error);
		}
	}

	onMount(() => {
		proctor = createProctor({
			onViolation,
			onNotice: showNotice,
			onLockdown,
			onResume,
			onFullscreenLost: retryFullscreenSoon,
			onPageLeave: sendExitBeacon,
			config: policy
		});
		proctor.start();
		document.addEventListener('visibilitychange', onVisibilityChange);
		window.addEventListener('online', onNetworkOnline);
		void tryResumeAttempt();

		return () => {
			document.removeEventListener('visibilitychange', onVisibilityChange);
			window.removeEventListener('online', onNetworkOnline);
			proctor?.stop();
			proctor = null;
			stopHeartbeat();
			if (noticeTimer) clearTimeout(noticeTimer);
			if (fullscreenRetryTimer) clearTimeout(fullscreenRetryTimer);
			clearTimer();
			releaseLocks();
		};
	});
</script>

<svelte:head>
	<title>ExamShield - CBT Portal</title>
</svelte:head>

{#if step === 'login'}
	<AuthLayout activeRole="student" subtitle="Portal ujian siswa">
		<StudentLogin onSubmit={handleStudentLogin} />
	</AuthLayout>
{:else}
	<div
		class="bg-slate-100 text-slate-800 flex flex-col font-sans overflow-x-hidden {step === 'exam'
			? 'h-[100dvh] overflow-hidden'
			: 'min-h-[100dvh]'}"
	>
		<Header {student} />

		<main class="flex-1 flex flex-col p-4 md:p-6 max-w-7xl mx-auto w-full relative min-h-0">
			{#if step === 'select'}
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
{/if}

{#if noticeMessage}
	<div
		class="fixed bottom-[calc(1.25rem+env(safe-area-inset-bottom))] left-1/2 z-[80] w-[calc(100%-2rem)] max-w-md -translate-x-1/2 rounded-lg px-4 py-2.5 text-sm font-semibold text-white shadow-xl {noticeLevel === 'danger'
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

<ExamEndedOverlay
	open={ended}
	title={endedTitle}
	reason={endedReason}
	allowForm={endedAllowForm}
	{examUrl}
	onLeave={leaveEndedExam}
/>
