import { listLogs } from '#lib/server/store.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	return { logs: await listLogs() };
}
