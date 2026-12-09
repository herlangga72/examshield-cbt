/**
 * Shared polling policy for student heartbeats and the teacher live monitor.
 *
 * A fixed interval makes every student poll on the same second, which creates
 * bursts after the exam bell. Jitter spreads those requests, while backoff
 * keeps a bad network from hammering the server.
 */

export const POLLING_POLICY = Object.freeze({
	examActiveMs: 8000,
	examHiddenMs: 30000,
	teacherActiveMs: 30000,
	teacherHiddenMs: 30000,
	/**
	 * Monitoring refresh while at least one student is locked. The unlock code
	 * rotates on every unlock, so a slow poll would show a code that no longer
	 * works when the next lockdown starts.
	 */
	teacherLockedMs: 5000,
	dashboardActiveMs: 30000,
	dashboardHiddenMs: 60000,
	maxBackoffMs: 60000,
	jitterRatio: 0.2
});

/** @param {number} value @param {number} min @param {number} max */
function clamp(value, min, max) {
	return Math.min(max, Math.max(min, value));
}

/**
 * @param {number} baseMs
 * @param {number} [random] A number in [0, 1). Injectable for tests.
 */
export function jitteredDelay(baseMs, random = Math.random()) {
	const ratio = clamp(Number(random) || 0, 0, 0.999999);
	const factor = 1 + (ratio * 2 - 1) * POLLING_POLICY.jitterRatio;
	// Keep the upper bound strictly below +20% even when rounding would land
	// exactly on it, so callers can rely on the documented jitter ceiling.
	const upperBound = Math.max(0, Math.ceil(baseMs * (1 + POLLING_POLICY.jitterRatio)) - 1);
	return Math.min(upperBound, Math.max(0, Math.round(baseMs * factor)));
}

/**
 * Compute the next poll delay.
 *
 * @param {{
 *   activeMs: number,
 *   hiddenMs: number,
 *   hidden?: boolean,
 *   failures?: number,
 *   random?: number,
 *   maxBackoffMs?: number
 * }} options
 */
export function nextPollDelay({
	activeMs,
	hiddenMs,
	hidden = false,
	failures = 0,
	random = Math.random(),
	maxBackoffMs = POLLING_POLICY.maxBackoffMs
}) {
	const base = hidden ? hiddenMs : activeMs;
	const retries = Math.max(0, Math.floor(Number(failures) || 0));

	// A healthy poll is never clamped by the retry cap. That keeps the hidden
	// dashboard at its configured 60 s instead of collapsing to the cap.
	if (retries === 0) return jitteredDelay(base, random);

	// Failed polls back off exponentially, are bounded by the cap, and never
	// become faster than the normal interval for the current visibility.
	const backoff = Math.max(base, Math.min(maxBackoffMs, base * 2 ** Math.min(retries, 4)));
	return Math.max(base, Math.min(maxBackoffMs, jitteredDelay(backoff, random)));
}

/**
 * Merge a delta response into the current list without losing rows that did
 * not change. Items rejected by `keep` are removed, which is how a finished
 * attempt disappears from the live monitor.
 *
 * @template {{ id: string, createdAt?: string }} T
 * @param {T[]} current
 * @param {T[]} changed
 * @param {(attempt: T) => boolean} keep
 * @returns {T[]}
 */
export function mergeAttemptDelta(current, changed, keep = () => true) {
	const byId = new Map(current.map((attempt) => [attempt.id, attempt]));

	for (const attempt of changed) {
		if (!attempt?.id) continue;
		if (keep(attempt)) byId.set(attempt.id, attempt);
		else byId.delete(attempt.id);
	}

	return [...byId.values()].sort((a, b) =>
		String(b.createdAt || '').localeCompare(String(a.createdAt || ''))
	);
}
