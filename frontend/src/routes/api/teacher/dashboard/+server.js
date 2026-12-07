import { json } from '@sveltejs/kit';
import { listDashboardTeacherAttempts } from '#lib/server/attempts.js';
import { requireTeacher } from '#lib/server/http.js';
import { listLogsSince, listTeacherExams } from '#lib/server/store.js';
import { buildTeacherDashboard } from '#lib/server/teacher-dashboard.js';
import { startOfPortalDayISO, todayISO } from '#lib/shared/utils/portal-time.js';

const NO_STORE = { 'cache-control': 'no-store' };

/**
 * Legacy-compatible read for the `/teacher` page load. Reuses the same server
 * modules and teacher authorization as the former `+page.server.js`, and
 * returns the exact decoded page-load shape.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	const now = Date.now();
	const todayStart = startOfPortalDayISO(now);
	const [exams, logs, attempts] = await Promise.all([
		listTeacherExams(),
		listLogsSince(todayStart, 1000),
		listDashboardTeacherAttempts(now)
	]);

	return json(
		{
			dashboard: buildTeacherDashboard({ attempts, logs, exams, now }),
			serverNow: now,
			today: todayISO(now)
		},
		{ headers: NO_STORE }
	);
}
