import { listOpenTeacherAttempts } from '#lib/server/attempts.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	return {
		active: await listOpenTeacherAttempts(),
		serverNow: Date.now()
	};
}
