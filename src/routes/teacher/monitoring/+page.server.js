import { listActiveTeacherAttempts } from '#lib/server/attempts.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	return {
		active: await listActiveTeacherAttempts(),
		serverNow: Date.now()
	};
}
