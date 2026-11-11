import { listPublicExams } from '#lib/server/store.js';

/** @type {import('./$types').PageServerLoad} */
export async function load({ locals }) {
	return {
		// Exam URLs and PINs are never included in the SSR payload.
		exams: await listPublicExams(),
		isTeacher: locals.teacher,
		user: locals.user
	};
}
