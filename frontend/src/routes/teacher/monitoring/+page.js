import { parseRoomQueryParam } from '#lib/features/exams/exam-rooms.js';

/** @param {unknown} value */
function asString(value) {
	return typeof value === 'string' ? value : '';
}

/** @param {unknown} value */
function asNullableString(value) {
	return typeof value === 'string' ? value : null;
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
function toTeacherAttempt(value) {
	if (!value || typeof value !== 'object') return null;
	const attempt = /** @type {Record<string, unknown>} */ (value);
	if (typeof attempt.id !== 'string' || attempt.id === '') return null;
	return {
		id: attempt.id,
		examId: asString(attempt.examId),
		subject: asString(attempt.subject),
		studentName: asString(attempt.studentName),
		nisn: asString(attempt.nisn),
		examRoom: asString(attempt.examRoom),
		status: asStatus(attempt.status),
		deadline: asNumber(attempt.deadline),
		remainingSeconds: asNumber(attempt.remainingSeconds),
		violations: asNumber(attempt.violations),
		strikes: asNumber(attempt.strikes),
		unlockCount: asNumber(attempt.unlockCount),
		extensionCount: asNumber(attempt.extensionCount),
		endedAt: asNullableString(attempt.endedAt),
		exitReason: asNullableString(attempt.exitReason),
		startedAt: asString(attempt.startedAt),
		createdAt: asString(attempt.createdAt),
		updatedAt: asString(attempt.updatedAt),
		resumeCount: asNumber(attempt.resumeCount),
		extendedMs: asNumber(attempt.extendedMs),
		lastExtendedAt: asNullableString(attempt.lastExtendedAt),
		lastExtensionReason: asNullableString(attempt.lastExtensionReason),
		locked: attempt.locked === true,
		unlockCode: asNullableString(attempt.unlockCode),
		lastViolationAt: asNullableString(attempt.lastViolationAt),
		lastViolationReason: asNullableString(attempt.lastViolationReason)
	};
}

/**
 * @typedef {{ id:string, examId:string, subject:string, studentName:string, nisn:string, examRoom:string, status:string, deadline:number, remainingSeconds:number, violations:number, strikes:number, unlockCount:number, extensionCount:number, endedAt:string|null, exitReason:string|null, startedAt:string, createdAt:string, updatedAt:string, resumeCount:number, extendedMs:number, lastExtendedAt:string|null, lastExtensionReason:string|null, locked:boolean, unlockCode:string|null, lastViolationAt:string|null, lastViolationReason:string|null }} TeacherAttempt
 * @typedef {{ active:TeacherAttempt[], serverNow:number, initialRoom:string }} MonitoringData
 */

/**
 * Universal load for the teacher monitoring page. Only the allowlisted teacher
 * attempt projection reaches the page; a network, auth or shape failure renders
 * an empty monitoring list rather than failing the route.
 * @type {import('./$types').PageLoad}
 * @returns {Promise<MonitoringData>}
 */
export async function load({ fetch, url }) {
	const initialRoom = parseRoomQueryParam(url?.searchParams?.get('room'));
	try {
		const response = await fetch('/api/teacher/monitoring', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (!response.ok) {
			console.warn(`[examshield] Monitoring guru tidak dapat dimuat (HTTP ${response.status}).`);
			return { active: [], serverNow: Date.now(), initialRoom };
		}

		const payload = await response.json().catch(() => null);
		/** @type {unknown[]} */
		const rawActive = Array.isArray(payload?.active) ? payload.active : [];
		const active = rawActive.map(toTeacherAttempt).filter((attempt) => attempt !== null);

		return { active, serverNow: asNumber(payload?.serverNow), initialRoom };
	} catch {
		console.warn('[examshield] Monitoring guru tidak dapat dimuat (jaringan).');
		return { active: [], serverNow: Date.now(), initialRoom };
	}
}
