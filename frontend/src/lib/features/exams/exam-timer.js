/**
 * Pure exam timer helpers.
 *
 * The timer is deadline-based: the page stores the epoch millisecond when the
 * exam ends and recomputes the remaining time on every tick. This keeps the
 * countdown accurate when the browser throttles timers while the page is
 * hidden (phones background `setInterval` aggressively).
 */

/**
 * @param {number} totalSeconds
 * @returns {string}
 */
export function formatDuration(totalSeconds) {
	const safe = Math.max(0, Math.floor(totalSeconds));
	const hrs = Math.floor(safe / 3600);
	const mins = Math.floor((safe % 3600) / 60);
	const secs = safe % 60;
	return `${String(hrs).padStart(2, '0')}:${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
}

/**
 * Whole seconds left until `deadline`, rounded up and never negative.
 *
 * @param {number} deadline Epoch milliseconds.
 * @param {number} [now] Epoch milliseconds, injectable for tests.
 * @returns {number}
 */
export function secondsRemaining(deadline, now = Date.now()) {
	return Math.max(0, Math.ceil((deadline - now) / 1000));
}
