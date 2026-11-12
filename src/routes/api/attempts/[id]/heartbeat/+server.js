import { json } from '@sveltejs/kit';
import { heartbeatAttempt } from '#lib/server/attempts.js';
import { errorResponse, readJson } from '#lib/server/http.js';
import { consume, rateKey } from '#lib/server/rate-limit.js';
import { clientAddress, rateLimitResponse } from '#lib/server/request.js';

const WINDOW_MS = 60 * 1000;
const MAX_REQUESTS = 120;

/** @type {import('./$types').RequestHandler} */
export async function POST(event) {
	const { params, request } = event;
	const ip = clientAddress(event);
	const limit = consume(rateKey(ip, `attempt-heartbeat:${params.id}`), MAX_REQUESTS, WINDOW_MS);
	if (!limit.allowed) return rateLimitResponse(limit.retryAfter);

	/** @type {{ clientId?: unknown }} */
	const body = await readJson(request);
	if (body instanceof Response) return body;

	const clientId = String(body.clientId ?? '').trim().slice(0, 80);
	if (clientId.length < 8) {
		return json({ message: 'Identitas perangkat tidak valid.' }, { status: 400 });
	}

	try {
		const started = performance.now();
		const attempt = await heartbeatAttempt(params.id, clientId);
		const duration = performance.now() - started;
		return json(
			{ ok: true, attempt, serverNow: Date.now() },
			{ headers: { 'Server-Timing': `heartbeat;dur=${duration.toFixed(1)}` } }
		);
	} catch (error) {
		return errorResponse(error);
	}
}
