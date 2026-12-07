import { json } from '@sveltejs/kit';

/**
 * @param {import('@sveltejs/kit').RequestEvent} event
 * @returns {string}
 */
export function clientAddress(event) {
	try {
		return event.getClientAddress();
	} catch {
		return 'unknown';
	}
}

/**
 * @param {number} retryAfter Seconds.
 */
export function rateLimitResponse(retryAfter) {
	return json(
		{
			message: `Terlalu banyak percobaan. Coba lagi dalam ${retryAfter} detik.`
		},
		{ status: 429, headers: { 'retry-after': String(retryAfter) } }
	);
}
