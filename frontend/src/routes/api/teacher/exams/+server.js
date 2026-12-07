import { json } from '@sveltejs/kit';
import { requireTeacher } from '#lib/server/http.js';
import { listTeacherExams } from '#lib/server/store.js';
import { todayISO } from '#lib/shared/utils/portal-time.js';

const NO_STORE = { 'cache-control': 'no-store' };

/**
 * Legacy-compatible read for the `/teacher/exams` page load. The teacher
 * projection intentionally includes the exam PIN and form URL because the
 * management page needs them; the teacher guard is the authorization boundary.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	return json(
		{ exams: await listTeacherExams(), today: todayISO() },
		{ headers: NO_STORE }
	);
}
