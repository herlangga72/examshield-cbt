import { listTeacherExams } from '#lib/server/store.js';
import { todayISO } from '#lib/portal-time.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	return { exams: await listTeacherExams(), today: todayISO() };
}
