const LOG_LIMIT = 500;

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
function toLog(value) {
	if (!value || typeof value !== 'object') return null;
	const log = /** @type {Record<string, unknown>} */ (value);
	if (typeof log.id !== 'string' || log.id === '') return null;
	return {
		id: log.id,
		createdAt: asString(log.createdAt),
		timestamp: asString(log.timestamp),
		studentName: asString(log.studentName),
		nisn: asString(log.nisn),
		subject: asString(log.subject),
		violationType: asString(log.violationType),
		totalViolations: asNumber(log.totalViolations),
		// Legacy audit rows predate both fields. Preserve their absence so the
		// page can apply its own display fallback without inventing storage data.
		kind: asNullableString(log.kind),
		attemptId: asNullableString(log.attemptId)
	};
}

/**
 * @typedef {{ id:string, createdAt:string, timestamp:string, studentName:string, nisn:string, subject:string, violationType:string, totalViolations:number, kind:string|null, attemptId:string|null, detail?:string }} ViolationLog
 * @typedef {{ logs:ViolationLog[], logLimit:number, truncated:boolean }} ViolationsData
 */

/**
 * Universal load for the teacher violations page. The endpoint returns the
 * legacy `{logs,logLimit,truncated}` page shape; the load applies a closed log
 * projection and safe bounds if the payload is malformed.
 * @type {import('./$types').PageLoad}
 * @returns {Promise<ViolationsData>}
 */
export async function load({ fetch }) {
	try {
		const response = await fetch('/api/teacher/violations', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (!response.ok) {
			console.warn(`[examshield] Log pelanggaran tidak dapat dimuat (HTTP ${response.status}).`);
			return { logs: [], logLimit: LOG_LIMIT, truncated: false };
		}

		const payload = await response.json().catch(() => null);
		/** @type {unknown[]} */
		const rawLogs = Array.isArray(payload?.logs) ? payload.logs : [];
		const logs = rawLogs.map(toLog).filter((log) => log !== null);

		return {
			logs,
			logLimit: asNumber(payload?.logLimit) || LOG_LIMIT,
			truncated: payload?.truncated === true
		};
	} catch {
		console.warn('[examshield] Log pelanggaran tidak dapat dimuat (jaringan).');
		return { logs: [], logLimit: LOG_LIMIT, truncated: false };
	}
}
