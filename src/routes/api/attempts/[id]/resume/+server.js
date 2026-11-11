import { json } from '@sveltejs/kit';
import { AttemptError, resumeAttempt, toClientAttempt } from '#lib/server/attempts.js';
import { consume, rateKey } from '#lib/server/rate-limit.js';
import { clientAddress, rateLimitResponse } from '#lib/server/request.js';
import { examUrl, findExam, getSettings, toPublicExam } from '#lib/server/store.js';

const WINDOW_MS = 60 * 1000;
const MAX_REQUESTS = 60;

/** @type {import('./$types').RequestHandler} */
export async function POST(event) {
	const { params, request } = event;
	const ip = clientAddress(event);
	const limit = consume(rateKey(ip, `attempt-resume:${params.id}`), MAX_REQUESTS, WINDOW_MS);
	if (!limit.allowed) return rateLimitResponse(limit.retryAfter);

	/** @type {{ clientId?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const clientId = String(body.clientId ?? '').trim().slice(0, 80);
	if (clientId.length < 8) {
		return json({ message: 'Identitas perangkat tidak valid.' }, { status: 400 });
	}

	try {
		const { attempt } = await resumeAttempt(params.id, clientId);
		const exam = await findExam(attempt.examId);
		const settings = await getSettings();
		const url = exam ? await examUrl(exam) : '';

		return json({
			ok: true,
			resumed: true,
			attempt: toClientAttempt(attempt),
			exam: exam
				? toPublicExam(exam, settings)
				: { id: attempt.examId, subject: attempt.subject },
			url,
			serverNow: Date.now()
		});
	} catch (error) {
		if (error instanceof AttemptError) {
			return json({ message: error.message, code: error.code }, { status: error.status });
		}
		throw error;
	}
}
