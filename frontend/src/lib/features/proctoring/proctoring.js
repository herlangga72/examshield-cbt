import { EXAM_POLICY } from '../exams/exam-policy.js';

/**
 * Mobile-first exam proctoring.
 *
 * Design goal: catch deliberate escapes (switching apps, pressing Back,
 * leaving the page) without punishing normal phone behaviour such as the
 * keyboard opening, a notification arriving, a permission dialog, or the
 * browser dropping fullscreen by itself.
 *
 * Rules:
 * - `visibilitychange` is the only signal that counts as "left the exam".
 *   A very short hide (< awayIgnoreMs) is treated as browser noise.
 * - Being hidden for `awayLockMs` or longer locks immediately.
 * - Back navigation is trapped with a history guard and counts as a strike.
 * - Fullscreen loss, window blur and devtools shortcuts are warnings only.
 *   They never lock, because phones fire them spuriously.
 */

/** @typedef {'info' | 'warn' | 'danger'} NoticeLevel */

export const PROCTOR_CONFIG = {
	/** Hide durations shorter than this are ignored as browser noise. */
	awayIgnoreMs: EXAM_POLICY.awayIgnoreMs,
	/** Hide durations at least this long trigger an immediate lockdown. */
	awayLockMs: EXAM_POLICY.awayLockMs,
	/** Strikes (app switch or Back) allowed before the screen locks. */
	strikesBeforeLockdown: EXAM_POLICY.strikesBeforeLockdown
};

/**
 * Phones and tablets, where blur/fullscreen events are unreliable.
 * @returns {boolean}
 */
export function isMobileDevice() {
	if (typeof navigator === 'undefined') return false;

	const ua = navigator.userAgent || '';
	const coarsePointer = window.matchMedia?.('(pointer: coarse)')?.matches ?? false;
	const touchPoints = navigator.maxTouchPoints ?? 0;

	return /Android|iPhone|iPad|iPod|Windows Phone|Mobile/i.test(ua) || (coarsePointer && touchPoints > 0);
}

/**
 * @param {number} ms
 * @returns {string}
 */
function formatAway(ms) {
	const seconds = Math.max(1, Math.round(ms / 1000));
	return `${seconds} detik`;
}

/**
 * @param {KeyboardEvent} event
 * @returns {string}
 */
function shortcutLabel(event) {
	const parts = [];
	if (event.ctrlKey) parts.push('Ctrl');
	if (event.metaKey) parts.push('Cmd');
	if (event.altKey) parts.push('Alt');
	if (event.shiftKey) parts.push('Shift');
	parts.push(event.key.length === 1 ? event.key.toUpperCase() : event.key);
	return parts.join('+');
}

/**
 * @param {{
 *   onViolation: (reason: string, strikes: number) => void,
 *   onNotice: (message: string, level?: NoticeLevel) => void,
 *   onLockdown: (reason: string) => void,
 *   onResume?: () => void,
 *   onFullscreenLost?: (mobile: boolean) => void,
 *   onPageLeave?: () => void,
 *   config?: Partial<typeof PROCTOR_CONFIG>
 * }} options
 */
export function createProctor(options) {
	const config = { ...PROCTOR_CONFIG, ...options.config };

	let running = false;
	let armed = false;
	let suspended = false;
	let mobile = false;
	let hiddenAt = 0;
	let strikes = 0;
	let guardArmed = false;

	/**
	 * @param {string} reason
	 * @param {{ instant?: boolean }} [flags]
	 */
	function raise(reason, flags = {}) {
		if (!armed || suspended) return;

		strikes += 1;
		options.onViolation(reason, strikes);

		if (flags.instant || strikes >= config.strikesBeforeLockdown) {
			options.onLockdown(reason);
		} else {
			options.onNotice(
				`Pelanggaran ${strikes}/${config.strikesBeforeLockdown}: ${reason}`,
				'warn'
			);
		}
	}

	function pushHistoryGuard() {
		try {
			history.pushState({ examGuard: Date.now() }, '', location.href);
			guardArmed = true;
		} catch {
			guardArmed = false;
		}
	}

	function handleVisibilityChange() {
		if (!armed) return;

		if (document.hidden) {
			if (!hiddenAt) hiddenAt = Date.now();
			return;
		}

		const away = hiddenAt ? Date.now() - hiddenAt : 0;
		hiddenAt = 0;
		options.onResume?.();

		if (away < config.awayIgnoreMs) return;

		if (away >= config.awayLockMs) {
			raise(`Berpindah aplikasi terlalu lama (${formatAway(away)})`, { instant: true });
			return;
		}

		raise(`Berpindah aplikasi atau tab lain (${formatAway(away)})`);
	}

	function handlePopState() {
		if (!armed) return;

		// Keep the student on the exam page. The exam ends through the exit PIN,
		// never through the browser Back button.
		if (guardArmed) pushHistoryGuard();
		raise('Menekan tombol kembali (Back)');
	}

	/** @param {BeforeUnloadEvent} event */
	function handleBeforeUnload(event) {
		if (!armed) return;
		event.preventDefault();
		event.returnValue = '';
		return '';
	}

	function handlePageHide() {
		if (!armed) return;
		options.onPageLeave?.();
	}

	function handleFullscreenChange() {
		if (!armed || document.fullscreenElement) return;

		// Never a strike: phones drop fullscreen for keyboards, dialogs and
		// app switching, and iOS does not support it at all.
		options.onFullscreenLost?.(mobile);
		if (!mobile) {
			options.onNotice('Layar penuh tertutup. Tekan tombol Layar Penuh untuk kembali.', 'info');
		}
	}

	/** @param {KeyboardEvent} event */
	function handleKeydown(event) {
		if (!armed) return;

		const key = event.key;
		const lower = key.toLowerCase();
		const isDevtoolsShortcut =
			key === 'F12' ||
			(event.ctrlKey && lower === 'u') ||
			(event.ctrlKey && event.shiftKey && ['i', 'j', 'c', 'k'].includes(lower)) ||
			(event.metaKey && event.altKey && ['i', 'j', 'c'].includes(lower));

		if (!isDevtoolsShortcut) return;

		event.preventDefault();
		event.stopPropagation();
		options.onNotice(`Tombol pintas ${shortcutLabel(event)} diblokir.`, 'warn');
	}

	/** @param {MouseEvent} event */
	function handleContextMenu(event) {
		if (!armed) return;
		event.preventDefault();
	}

	return {
		start() {
			if (running || typeof window === 'undefined') return;
			running = true;
			mobile = isMobileDevice();

			document.addEventListener('visibilitychange', handleVisibilityChange);
			document.addEventListener('fullscreenchange', handleFullscreenChange);
			document.addEventListener('contextmenu', handleContextMenu);
			window.addEventListener('popstate', handlePopState);
			window.addEventListener('beforeunload', handleBeforeUnload);
			window.addEventListener('pagehide', handlePageHide);
			window.addEventListener('keydown', handleKeydown, true);
		},

		stop() {
			if (!running) return;
			running = false;

			document.removeEventListener('visibilitychange', handleVisibilityChange);
			document.removeEventListener('fullscreenchange', handleFullscreenChange);
			document.removeEventListener('contextmenu', handleContextMenu);
			window.removeEventListener('popstate', handlePopState);
			window.removeEventListener('beforeunload', handleBeforeUnload);
			window.removeEventListener('pagehide', handlePageHide);
			window.removeEventListener('keydown', handleKeydown, true);

			this.disarm();
		},

		/** Begin protecting an active exam session. */
		arm(initialStrikes = 0) {
			armed = true;
			suspended = false;
			strikes = Math.max(0, Number(initialStrikes) || 0);
			hiddenAt = 0;
			pushHistoryGuard();
		},

		/** Stop protecting (exam finished/unmounted). */
		disarm() {
			armed = false;
			suspended = false;
			strikes = 0;
			hiddenAt = 0;
			guardArmed = false;
		},

		/** Ignore further signals while the lockdown overlay is already shown. */
		suspend() {
			suspended = true;
			hiddenAt = 0;
		},

		/** Resume detection after a teacher unlock. */
		resume() {
			suspended = false;
			hiddenAt = 0;
		},

		/** Called after a teacher unlock so the student is not re-locked instantly. */
		resetStrikes() {
			strikes = 0;
		},

		/**
		 * Adopt the server's strike count.
		 *
		 * The server deduplicates an identical violation inside a short window,
		 * so a double-fired client event must not leave the two counts apart.
		 * Keeping them equal means the overlay and the teacher panel agree on
		 * whether the student is locked.
		 * @param {number} value
		 */
		syncStrikes(value) {
			strikes = Math.max(0, Math.floor(Number(value) || 0));
		}
	};
}
