import { json } from '@sveltejs/kit';
import { verifyExitPin } from '#lib/server/auth.js';
import { AttemptError, endAttempt } from '#lib/server/attempts.js';
import { consume, rateKey, reset } from '#lib/server/rate-limit.js';
import { clientAddress, rateLimitResponse } from '#lib/server/request.js';

const WINDOW_MS = 5 * 60 * 1000;
const MAX_ATTEMPTS = 6;

/** @type {import('./$types').RequestHandler} */
export async function POST(event) {
	const { params, request } = event;
	const ip = clientAddress(event);
	const key = rateKey(ip, `attempt-exit:${params.id}`);
	const limit = consume(key, MAX_ATTEMPTS, WINDOW_MS);
	if (!limit.allowed) return rateLimitResponse(limit.retryAfter);

	/** @type {{ clientId?: unknown, pin?: unknown, reason?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const clientId = String(body.clientId ?? '').trim().slice(0, 80);
	const pin = String(body.pin ?? '').trim();
	const reason = String(body.reason ?? 'Ujian diakhiri dengan PIN guru').trim();

	if (clientId.length < 8) {
		return json({ message: 'Identitas perangkat tidak valid.' }, { status: 400 });
	}
	if (!verifyExitPin(pin)) {
		return json({ message: 'PIN Guru Salah! Konfirmasi dengan pengawas Anda.' }, { status: 401 });
	}

	reset(key);

	try {
		await endAttempt(params.id, { clientId, reason });
		return json({ ok: true });
	} catch (error) {
		if (error instanceof AttemptError) {
			return json({ message: error.message, code: error.code }, { status: error.status });
		}
		throw error;
	}
}
