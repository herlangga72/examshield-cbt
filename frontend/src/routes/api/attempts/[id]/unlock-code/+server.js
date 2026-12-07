import { json } from '@sveltejs/kit';
import { refreshUnlockCode, toTeacherAttempt } from '#lib/server/attempts.js';
import { errorResponse, requireTeacher } from '#lib/server/http.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ params, locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	try {
		const attempt = await refreshUnlockCode(params.id);
		return json({ ok: true, attempt: toTeacherAttempt(attempt) });
	} catch (error) {
		return errorResponse(error);
	}
}
