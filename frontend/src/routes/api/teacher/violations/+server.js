import { json } from '@sveltejs/kit';
import { requireTeacher } from '#lib/server/http.js';
import { listRecentLogs } from '#lib/server/store.js';

const LOG_LIMIT = 500;
const NO_STORE = { 'cache-control': 'no-store' };

/**
 * Legacy-compatible read for the `/teacher/violations` page load. The shape
 * and truncation flag match the former `+page.server.js` exactly.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	const logs = await listRecentLogs(LOG_LIMIT);
	return json(
		{ logs, logLimit: LOG_LIMIT, truncated: logs.length === LOG_LIMIT },
		{ headers: NO_STORE }
	);
}
