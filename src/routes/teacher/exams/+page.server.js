import { listTeacherExams } from '#lib/server/store.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	return { exams: await listTeacherExams() };
}
