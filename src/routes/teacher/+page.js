/** @param {unknown} value */
function asString(value) {
	return typeof value === 'string' ? value : '';
}

/** @param {unknown} value */
function asNullableString(value) {
	return typeof value === 'string' && value !== '' ? value : null;
}

/** @param {unknown} value */
function asNumber(value) {
	return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

/** @param {unknown} value */
function asStatus(value) {
	return value === 'active' || value === 'finished' || value === 'expired' ? value : 'expired';
}

/** @param {unknown} value */
function asList(value) {
	return Array.isArray(value) ? value : [];
}

/** @param {unknown} value */
function toDashboardAttempt(value) {
	if (!value || typeof value !== 'object') return null;
	const attempt = /** @type {Record<string, unknown>} */ (value);
	if (typeof attempt.id !== 'string' || attempt.id === '') return null;
	return {
		id: attempt.id,
		examId: asString(attempt.examId),
		subject: asString(attempt.subject),
		studentName: asString(attempt.studentName),
		nisn: asString(attempt.nisn),
		status: asStatus(attempt.status),
		deadline: asNumber(attempt.deadline),
		remainingSeconds: asNumber(attempt.remainingSeconds),
		strikes: asNumber(attempt.strikes),
		violations: asNumber(attempt.violations),
		endedAt: asNullableString(attempt.endedAt)
	};
}

/** @param {unknown} value */
function toExamProgress(value) {
	if (!value || typeof value !== 'object') return null;
	const group = /** @type {Record<string, unknown>} */ (value);
	return {
		examId: asNullableString(group.examId),
		subject: asString(group.subject),
		date: asNullableString(group.date),
		startTime: asNullableString(group.startTime),
		endTime: asNullableString(group.endTime),
		examMissing: group.examMissing === true,
		active: asNumber(group.active),
		finished: asNumber(group.finished),
		expired: asNumber(group.expired),
		total: asNumber(group.total),
		completionRate: asNumber(group.completionRate)
	};
}

/** @param {unknown} value */
function toTodayExam(value) {
	if (!value || typeof value !== 'object') return null;
	const exam = /** @type {Record<string, unknown>} */ (value);
	return {
		examId: asString(exam.examId),
		subject: asString(exam.subject),
		startTime: asString(exam.startTime),
		endTime: asString(exam.endTime),
		duration: asNumber(exam.duration),
		state: asString(exam.state)
	};
}

/** @param {unknown} value */
function toRecentLog(value) {
	if (!value || typeof value !== 'object') return null;
	const log = /** @type {Record<string, unknown>} */ (value);
	if (typeof log.id !== 'string' || log.id === '') return null;
	return {
		id: log.id,
		// Legacy dashboard logs may predate `kind`; keep absence as null so the
		// renderer's explicit fallback applies instead of fabricating a kind.
		kind: asNullableString(log.kind),
		studentName: asString(log.studentName),
		nisn: asString(log.nisn),
		subject: asString(log.subject),
		violationType: asString(log.violationType),
		timestamp: asString(log.timestamp),
		createdAt: asString(log.createdAt)
	};
}

/** @param {unknown} value */
function toStats(value) {
	const stats =
		value && typeof value === 'object' ? /** @type {Record<string, unknown>} */ (value) : {};
	return {
		activeCount: asNumber(stats.activeCount),
		finishedToday: asNumber(stats.finishedToday),
		expiredCount: asNumber(stats.expiredCount),
		violationsToday: asNumber(stats.violationsToday),
		completionRate: asNumber(stats.completionRate)
	};
}

/** @param {unknown} value */
function toDashboard(value) {
	const source =
		value && typeof value === 'object' ? /** @type {Record<string, unknown>} */ (value) : {};
	return {
		stats: toStats(source.stats),
		attentionAttempts: asList(source.attentionAttempts)
			.map(toDashboardAttempt)
			.filter((attempt) => attempt !== null),
		activeAttempts: asList(source.activeAttempts)
			.map(toDashboardAttempt)
			.filter((attempt) => attempt !== null),
		examProgress: asList(source.examProgress)
			.map(toExamProgress)
			.filter((group) => group !== null),
		todayExams: asList(source.todayExams)
			.map(toTodayExam)
			.filter((exam) => exam !== null),
		recentLogs: asList(source.recentLogs)
			.map(toRecentLog)
			.filter((log) => log !== null),
		today: asString(source.today),
		serverNow: asNumber(source.serverNow)
	};
}

/**
 * @typedef {{ id:string, examId:string, subject:string, studentName:string, nisn:string, status:string, deadline:number, remainingSeconds:number, strikes:number, violations:number, endedAt:string|null }} DashboardAttempt
 * @typedef {{ examId:string, subject:string, startTime:string, endTime:string, duration:number, state:string }} TodayExam
 * @typedef {{ id:string, kind:string|null, studentName:string, nisn:string, subject:string, violationType:string, timestamp:string, createdAt:string }} RecentLog
 * @typedef {{ stats:{activeCount:number,finishedToday:number,expiredCount:number,violationsToday:number,completionRate:number}, attentionAttempts:DashboardAttempt[], activeAttempts:DashboardAttempt[], examProgress:Array<{examId:string|null,subject:string,date:string|null,startTime:string|null,endTime:string|null,examMissing:boolean,active:number,finished:number,expired:number,total:number,completionRate:number}>, todayExams:TodayExam[], recentLogs:RecentLog[], today:string, serverNow:number }} Dashboard
 * @typedef {{ dashboard: Dashboard, serverNow:number, today:string }} DashboardData
 */

/**
 * Universal load for the teacher dashboard. The API is same-origin, but the
 * response is still treated as an untrusted boundary and reduced to the fields
 * the dashboard may render. Failures render an empty, non-secret state.
 * @type {import('./$types').PageLoad}
 * @returns {Promise<DashboardData>}
 */
export async function load({ fetch }) {
	try {
		const response = await fetch('/api/teacher/dashboard', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (!response.ok) {
			console.warn(`[examshield] Dashboard guru tidak dapat dimuat (HTTP ${response.status}).`);
			return { dashboard: toDashboard(null), serverNow: Date.now(), today: '' };
		}

		const payload = await response.json().catch(() => null);
		if (!payload || typeof payload !== 'object') {
			return { dashboard: toDashboard(null), serverNow: Date.now(), today: '' };
		}

		return {
			dashboard: toDashboard(payload.dashboard),
			serverNow: asNumber(payload.serverNow),
			today: asString(payload.today)
		};
	} catch {
		console.warn('[examshield] Dashboard guru tidak dapat dimuat (jaringan).');
		return { dashboard: toDashboard(null), serverNow: Date.now(), today: '' };
	}
}
