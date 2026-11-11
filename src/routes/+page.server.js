import { listPublicExams } from '#lib/server/store.js';

/** @type {import('./$types').PageServerLoad} */
export function load({ locals }) {
	return {
		// Exam URLs and PINs are never included in the SSR payload.
		exams: listPublicExams(),
		isTeacher: locals.teacher
	};
}
