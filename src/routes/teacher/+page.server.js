import { listTeacherAttempts } from '#lib/server/attempts.js';
import { listLogs, listTeacherExams } from '#lib/server/store.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	const [exams, logs, attempts] = await Promise.all([
		listTeacherExams(),
		listLogs(),
		listTeacherAttempts()
	]);

	const active = attempts.filter((attempt) => attempt.status === 'active');
	const today = new Date().toISOString().slice(0, 10);
	const violationsToday = logs.filter(
		(log) => String(log.createdAt ?? '').startsWith(today) && (log.kind ?? 'violation') === 'violation'
	).length;

	return {
		stats: {
			activeCount: active.length,
			examCount: exams.length,
			violationsToday,
			totalAttempts: attempts.length
		},
		activeAttempts: active.slice(0, 8),
		recentLogs: logs.slice(-8).reverse()
	};
}
