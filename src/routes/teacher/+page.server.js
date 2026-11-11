import { listTeacherAttempts } from '#lib/server/attempts.js';
import { listLogs, listTeacherExams } from '#lib/server/store.js';
import { buildTeacherDashboard } from '#lib/server/teacher-dashboard.js';
import { todayISO } from '#lib/portal-time.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	const now = Date.now();
	const [exams, logs, attempts] = await Promise.all([
		listTeacherExams(),
		listLogs(),
		listTeacherAttempts(now)
	]);

	return {
		dashboard: buildTeacherDashboard({ attempts, logs, exams, now }),
		serverNow: now,
		today: todayISO(now)
	};
}
