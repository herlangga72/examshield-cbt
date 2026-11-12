import { listRecentLogs } from '#lib/server/store.js';

const LOG_LIMIT = 500;

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	const logs = await listRecentLogs(LOG_LIMIT);
	return { logs, logLimit: LOG_LIMIT, truncated: logs.length === LOG_LIMIT };
}
