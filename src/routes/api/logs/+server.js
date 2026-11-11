import { json } from '@sveltejs/kit';
import { listLogs } from '#lib/server/store.js';

/**
 * Teacher-only audit log feed. Students can no longer POST here: violations
 * are written by /api/attempts/[id]/violations using the server-side attempt.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}
	return json({ logs: await listLogs() });
}
