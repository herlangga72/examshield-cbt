import { json } from '@sveltejs/kit';
import { recordViolation } from '#lib/server/attempts.js';
import { AppError } from '#lib/server/errors.js';
import { errorResponse, readJson } from '#lib/server/http.js';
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
	const body = await readJson(request);
	if (body instanceof Response) return body;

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
		if (error instanceof AppError && error.code === 'expired') {
			return json(
				{ message: error.message, code: error.code, expired: true },
				{ status: error.status }
			);
		}
		return errorResponse(error);
	}
}
