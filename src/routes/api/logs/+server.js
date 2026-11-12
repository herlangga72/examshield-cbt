import { json } from '@sveltejs/kit';
import { requireTeacher } from '#lib/server/http.js';
import { listLogs } from '#lib/server/store.js';

/**
 * Teacher-only audit log feed. Students can no longer POST here: violations
 * are written by /api/attempts/[id]/violations using the server-side attempt.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;
	return json({ logs: await listLogs() });
}
