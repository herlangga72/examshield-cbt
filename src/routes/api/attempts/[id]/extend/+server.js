import { json } from '@sveltejs/kit';
import { AttemptError, extendAttempt, toTeacherAttempt } from '#lib/server/attempts.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ params, request, locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}

	/** @type {{ minutes?: unknown, reason?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	try {
		const attempt = await extendAttempt(params.id, {
			minutes: Number(body.minutes),
			reason: String(body.reason ?? '')
		});
		return json({ ok: true, attempt: toTeacherAttempt(attempt) });
	} catch (error) {
		if (error instanceof AttemptError) {
			return json({ message: error.message, code: error.code }, { status: error.status });
		}
		throw error;
	}
}
