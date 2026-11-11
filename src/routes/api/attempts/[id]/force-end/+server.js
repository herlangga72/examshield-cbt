import { json } from '@sveltejs/kit';
import { AttemptError, endAttempt, toTeacherAttempt } from '#lib/server/attempts.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ params, locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}

	try {
		const attempt = await endAttempt(params.id, {
			reason: 'Diakhiri oleh guru melalui panel'
		});
		return json({ ok: true, attempt: toTeacherAttempt(attempt) });
	} catch (error) {
		if (error instanceof AttemptError) {
			return json({ message: error.message, code: error.code }, { status: error.status });
		}
		throw error;
	}
}
