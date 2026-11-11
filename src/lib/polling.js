/**
 * Shared polling policy for student heartbeats and the teacher live monitor.
 *
 * A fixed interval makes every student poll on the same second, which creates
 * bursts after the exam bell. Jitter spreads those requests, while backoff
 * keeps a bad network from hammering the server.
 */

export const POLLING_POLICY = Object.freeze({
	examActiveMs: 5000,
	examHiddenMs: 15000,
	teacherActiveMs: 5000,
	teacherHiddenMs: 15000,
	dashboardActiveMs: 15000,
	dashboardHiddenMs: 60000,
	maxBackoffMs: 30000,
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
	return Math.max(0, Math.round(baseMs * factor));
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
	const backoff = retries > 0 ? Math.min(maxBackoffMs, base * 2 ** Math.min(retries, 4)) : base;
	return Math.min(maxBackoffMs, jitteredDelay(backoff, random));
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
