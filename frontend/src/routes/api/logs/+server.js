import { json } from '@sveltejs/kit';
import { requireTeacher } from '#lib/server/http.js';
import { listRecentLogs } from '#lib/server/store.js';

/**
 * Teacher-only audit log feed. Students can no longer POST here: violations
 * are written by /api/attempts/[id]/violations using the server-side attempt.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals, url }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	const requested = Number(url.searchParams.get('limit') ?? 200);
	const limit = Number.isFinite(requested)
		? Math.min(Math.max(Math.trunc(requested), 1), 1000)
		: 200;
	const logs = await listRecentLogs(limit);

	return json({ logs, limit });
}
