import { json } from '@sveltejs/kit';
import { extendAttempt, toTeacherAttempt } from '#lib/server/attempts.js';
import { errorResponse, readJson, requireTeacher } from '#lib/server/http.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ params, request, locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	/** @type {{ minutes?: unknown, reason?: unknown }} */
	const body = await readJson(request);
	if (body instanceof Response) return body;

	try {
		const attempt = await extendAttempt(params.id, {
			minutes: Number(body.minutes),
			reason: String(body.reason ?? '')
		});
		return json({ ok: true, attempt: toTeacherAttempt(attempt) });
	} catch (error) {
		return errorResponse(error);
	}
}
