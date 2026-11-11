import { json } from '@sveltejs/kit';
import { AttemptError, recordViolation } from '#lib/server/attempts.js';
import { consume, rateKey } from '#lib/server/rate-limit.js';
import { clientAddress, rateLimitResponse } from '#lib/server/request.js';

const WINDOW_MS = 60 * 1000;
const MAX_REQUESTS = 60;

/** @type {import('./$types').RequestHandler} */
export async function POST(event) {
	const { params, request } = event;
	const ip = clientAddress(event);
	const limit = consume(rateKey(ip, `attempt-violation:${params.id}`), MAX_REQUESTS, WINDOW_MS);
	if (!limit.allowed) return rateLimitResponse(limit.retryAfter);

	/** @type {{ clientId?: unknown, reason?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const clientId = String(body.clientId ?? '').trim().slice(0, 80);
	const reason = String(body.reason ?? '').trim();

	if (clientId.length < 8 || !reason) {
		return json({ message: 'Data pelanggaran tidak lengkap.' }, { status: 400 });
	}

	try {
		const result = await recordViolation(params.id, clientId, reason);
		return json({
			ok: true,
			violations: result.violations,
			strikes: result.strikes,
			shouldLock: result.shouldLock
		});
	} catch (error) {
		if (error instanceof AttemptError) {
			return json(
				{ message: error.message, code: error.code, expired: error.code === 'expired' },
				{ status: error.status }
			);
		}
		throw error;
	}
}
