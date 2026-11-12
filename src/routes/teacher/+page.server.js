import { listDashboardTeacherAttempts } from '#lib/server/attempts.js';
import { listLogsSince, listTeacherExams } from '#lib/server/store.js';
import { buildTeacherDashboard } from '#lib/server/teacher-dashboard.js';
import { startOfPortalDayISO, todayISO } from '#lib/portal-time.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	const now = Date.now();
	const todayStart = startOfPortalDayISO(now);
	const [exams, logs, attempts] = await Promise.all([
		listTeacherExams(),
		listLogsSince(todayStart, 1000),
		listDashboardTeacherAttempts(now)
	]);

	return {
		dashboard: buildTeacherDashboard({ attempts, logs, exams, now }),
		serverNow: now,
		today: todayISO(now)
	};
}
