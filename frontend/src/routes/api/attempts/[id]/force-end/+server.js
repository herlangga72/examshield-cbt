import { json } from '@sveltejs/kit';
import { endAttempt, toTeacherAttempt } from '#lib/server/attempts.js';
import { errorResponse, requireTeacher } from '#lib/server/http.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ params, locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	try {
		const attempt = await endAttempt(params.id, {
			reason: 'Diakhiri oleh guru melalui panel'
		});
		return json({ ok: true, attempt: toTeacherAttempt(attempt) });
	} catch (error) {
		return errorResponse(error);
	}
}
