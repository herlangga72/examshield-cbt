/**
 * In-memory sliding-window limiter for auth and PIN endpoints.
 *
 * Cloud Run can run multiple instances, so this is per-instance protection.
 * It still makes online PIN guessing and login spraying impractical while
 * keeping the implementation dependency-free.
 */

/** @type {Map<string, { count: number, resetAt: number }>} */
const buckets = new Map();
const MAX_BUCKETS = 5000;

/**
 * @param {string} key
 * @param {number} limit
 * @param {number} windowMs
 * @returns {{ allowed: boolean, remaining: number, retryAfter: number }}
 */
export function consume(key, limit, windowMs) {
	const now = Date.now();

	if (buckets.size > MAX_BUCKETS) {
		for (const [bucketKey, bucket] of buckets) {
			if (bucket.resetAt <= now) buckets.delete(bucketKey);
		}
	}

	let bucket = buckets.get(key);
	if (!bucket || bucket.resetAt <= now) {
		bucket = { count: 0, resetAt: now + windowMs };
		buckets.set(key, bucket);
	}

	bucket.count += 1;
	const allowed = bucket.count <= limit;

	return {
		allowed,
		remaining: Math.max(0, limit - bucket.count),
		retryAfter: Math.max(1, Math.ceil((bucket.resetAt - now) / 1000))
	};
}

/** @param {string} key */
export function reset(key) {
	buckets.delete(key);
}

/**
 * @param {string} address
 * @param {string} scope
 */
export function rateKey(address, scope) {
	return `${scope}:${address || 'unknown'}`;
}

/** Visible for tests. */
export function clearAll() {
	buckets.clear();
}
