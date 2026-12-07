import { dateTimeInPortal, todayISO } from '../shared/utils/portal-time.js';

const OPEN_WINDOW_MS = 12 * 60 * 60 * 1000;
const ATTENTION_STRIKES = 2;
const ATTENTION_VIOLATIONS = 3;
const ATTENTION_REMAINING_SECONDS = 300;
const MAX_ATTENTION = 8;
const MAX_ACTIVE = 8;
const MAX_LOGS = 10;

/** @param {any} attempt @param {number} now */
function statusFor(attempt, now) {
	if (attempt.status === 'finished') return 'finished';
	if (attempt.status === 'expired') return 'expired';
	if (Number(attempt.deadline) <= now) return 'expired';
	return 'active';
}

/** @param {any} attempt @param {number} now */
function remainingSecondsFor(attempt, now) {
	return Math.max(0, Math.ceil((Number(attempt.deadline) - now) / 1000));
}

/** @param {any} attempt */
function expiredAt(attempt) {
	const parsed = Date.parse(attempt.endedAt || '');
	if (Number.isFinite(parsed)) return parsed;
	return Number(attempt.deadline) || 0;
}

/** @param {string | null | undefined} value @param {string} today */
function isToday(value, today) {
	if (!value) return false;
	const parsed = Date.parse(value);
	if (!Number.isFinite(parsed)) return false;
	return todayISO(parsed) === today;
}

/** @param {any} attempt @param {number} now */
function toDashboardAttempt(attempt, now) {
	return {
		id: attempt.id,
		examId: attempt.examId,
		subject: attempt.subject,
		studentName: attempt.studentName,
		nisn: attempt.nisn,
		status: statusFor(attempt, now),
		deadline: Number(attempt.deadline),
		remainingSeconds: remainingSecondsFor(attempt, now),
		strikes: Number(attempt.strikes) || 0,
		violations: Number(attempt.violations) || 0,
		endedAt: attempt.endedAt ?? null
	};
}

/** @param {any} exam @param {number} now */
function examState(exam, now) {
	const start = dateTimeInPortal(exam.date, exam.startTime);
	const end = dateTimeInPortal(exam.date, exam.endTime);
	if (!Number.isFinite(start) || !Number.isFinite(end)) return 'finished';
	if (now < start) return 'upcoming';
	if (now <= end) return 'running';
	return 'finished';
}

/**
 * @param {{
 *   attempts: any[],
 *   logs: any[],
 *   exams: any[],
 *   now?: number
 * }} input
 */
export function buildTeacherDashboard({ attempts, logs, exams, now = Date.now() }) {
	const today = todayISO(now);
	const enriched = attempts.map((attempt) => ({
		...attempt,
		dashboardStatus: statusFor(attempt, now),
		dashboardRemaining: remainingSecondsFor(attempt, now)
	}));

	const active = enriched.filter((attempt) => attempt.dashboardStatus === 'active');
	const expired = enriched.filter(
		(attempt) =>
			attempt.dashboardStatus === 'expired' &&
			expiredAt(attempt) >= now - OPEN_WINDOW_MS
	);
	const finishedToday = enriched.filter(
		(attempt) =>
			attempt.dashboardStatus === 'finished' && isToday(attempt.endedAt, today)
	);

	const createdToday = enriched.filter((attempt) => isToday(attempt.createdAt, today));
	const finishedCreatedToday = createdToday.filter(
		(attempt) => attempt.dashboardStatus === 'finished'
	).length;
	const completionRate =
		createdToday.length > 0
			? Math.round((finishedCreatedToday / createdToday.length) * 100)
			: 0;

	const violationsToday = logs.filter(
		(log) =>
			(log.kind ?? 'violation') === 'violation' && isToday(log.createdAt, today)
	).length;

	const attentionAttempts = active
		.filter(
			(attempt) =>
				(Number(attempt.strikes) || 0) >= ATTENTION_STRIKES ||
				(Number(attempt.violations) || 0) >= ATTENTION_VIOLATIONS ||
				attempt.dashboardRemaining <= ATTENTION_REMAINING_SECONDS
		)
		.sort(
			(a, b) =>
				(Number(b.strikes) || 0) - (Number(a.strikes) || 0) ||
				(Number(b.violations) || 0) - (Number(a.violations) || 0) ||
				a.dashboardRemaining - b.dashboardRemaining
		)
		.slice(0, MAX_ATTENTION)
		.map((attempt) => toDashboardAttempt(attempt, now));

	const activeAttempts = active
		.slice()
		.sort((a, b) => a.dashboardRemaining - b.dashboardRemaining)
		.slice(0, MAX_ACTIVE)
		.map((attempt) => toDashboardAttempt(attempt, now));

	const examById = new Map(exams.map((exam) => [exam.id, exam]));
	/** @type {Map<string, any>} */
	const groups = new Map();

	for (const attempt of enriched) {
		const exam = examById.get(attempt.examId);
		const key = exam ? `exam:${exam.id}` : `subject:${attempt.subject || 'unknown'}`;
		if (!groups.has(key)) {
			groups.set(key, {
				examId: exam?.id ?? null,
				subject: exam?.subject ?? attempt.subject ?? 'Mapel tidak ditemukan',
				date: exam?.date ?? null,
				startTime: exam?.startTime ?? null,
				endTime: exam?.endTime ?? null,
				examMissing: !exam,
				active: 0,
				finished: 0,
				expired: 0,
				total: 0
			});
		}

		const group = groups.get(key);
		group.total += 1;
		if (attempt.dashboardStatus === 'active') group.active += 1;
		else if (attempt.dashboardStatus === 'finished') group.finished += 1;
		else group.expired += 1;
	}

	for (const exam of exams) {
		if (exam.date !== today || groups.has(`exam:${exam.id}`)) continue;
		groups.set(`exam:${exam.id}`, {
			examId: exam.id,
			subject: exam.subject,
			date: exam.date,
			startTime: exam.startTime,
			endTime: exam.endTime,
			examMissing: false,
			active: 0,
			finished: 0,
			expired: 0,
			total: 0
		});
	}

	const examProgress = [...groups.values()]
		.map((group) => ({
			...group,
			completionRate:
				group.total > 0 ? Math.round((group.finished / group.total) * 100) : 0
		}))
		.sort((a, b) => {
			const aToday = a.date === today ? 0 : 1;
			const bToday = b.date === today ? 0 : 1;
			if (aToday !== bToday) return aToday - bToday;
			const byTime = String(a.startTime || '99:99').localeCompare(
				String(b.startTime || '99:99')
			);
			if (byTime !== 0) return byTime;
			return String(a.subject).localeCompare(String(b.subject));
		});

	const todayExams = exams
		.filter((exam) => exam.date === today)
		.sort((a, b) => String(a.startTime).localeCompare(String(b.startTime)))
		.map((exam) => ({
			examId: exam.id,
			subject: exam.subject,
			startTime: exam.startTime,
			endTime: exam.endTime,
			duration: exam.duration,
			state: examState(exam, now)
		}));

	const recentLogs = logs
		.slice()
		.sort((a, b) => String(b.createdAt || '').localeCompare(String(a.createdAt || '')))
		.slice(0, MAX_LOGS)
		.map((log) => ({
			id: log.id,
			kind: log.kind ?? 'violation',
			studentName: log.studentName,
			nisn: log.nisn,
			subject: log.subject,
			violationType: log.violationType ?? log.detail ?? '',
			timestamp: log.timestamp,
			createdAt: log.createdAt
		}));

	return {
		stats: {
			activeCount: active.length,
			finishedToday: finishedToday.length,
			expiredCount: expired.length,
			violationsToday,
			completionRate
		},
		attentionAttempts,
		activeAttempts,
		examProgress,
		todayExams,
		recentLogs,
		today,
		serverNow: now
	};
}
