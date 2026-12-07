import { json } from '@sveltejs/kit';
import { listOpenTeacherAttempts } from '#lib/server/attempts.js';
import { requireTeacher } from '#lib/server/http.js';

const NO_STORE = { 'cache-control': 'no-store' };

/**
 * Legacy-compatible read for the `/teacher/monitoring` page load. Uses the
 * same open-attempt semantics and teacher authorization as the former server
 * load.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	return json(
		{
			active: await listOpenTeacherAttempts(),
			serverNow: Date.now()
		},
		{ headers: NO_STORE }
	);
}
