import { EXAM_POLICY } from '#lib/features/exams/exam-policy.js';

/** @param {unknown} value */
function asString(value) {
	return typeof value === 'string' ? value : '';
}

/** @param {unknown} value @param {number} fallback */
function asNumber(value, fallback) {
	return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

/** @param {unknown} value */
function toPolicy(value) {
	const policy =
		value && typeof value === 'object' ? /** @type {Record<string, unknown>} */ (value) : {};
	return {
		strikesBeforeLockdown: asNumber(
			policy.strikesBeforeLockdown,
			EXAM_POLICY.strikesBeforeLockdown
		),
		awayIgnoreMs: asNumber(policy.awayIgnoreMs, EXAM_POLICY.awayIgnoreMs),
		awayLockMs: asNumber(policy.awayLockMs, EXAM_POLICY.awayLockMs),
		maxViolationReasonLength: asNumber(
			policy.maxViolationReasonLength,
			EXAM_POLICY.maxViolationReasonLength
		),
		attemptResumeGraceMs: asNumber(policy.attemptResumeGraceMs, EXAM_POLICY.attemptResumeGraceMs),
		violationDedupeMs: asNumber(policy.violationDedupeMs, EXAM_POLICY.violationDedupeMs)
	};
}

/**
 * @typedef {{ strikesBeforeLockdown:number, awayIgnoreMs:number, awayLockMs:number, maxViolationReasonLength:number, attemptResumeGraceMs:number, violationDedupeMs:number }} ExamPolicy
 * @typedef {{ settings:{ webhookUrl:string }, policy:ExamPolicy }} TeacherSettingsData
 */

/**
 * Universal load for the teacher settings page. The page may only render the
 * webhook URL and the client policy constants; the global form URL is never
 * forwarded by this endpoint or this allowlist.
 * @type {import('./$types').PageLoad}
 * @returns {Promise<TeacherSettingsData>}
 */
export async function load({ fetch }) {
	try {
		const response = await fetch('/api/teacher/settings', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (!response.ok) {
			console.warn(`[examshield] Pengaturan guru tidak dapat dimuat (HTTP ${response.status}).`);
			return { settings: { webhookUrl: '' }, policy: toPolicy(null) };
		}

		const payload = await response.json().catch(() => null);
		const settings =
			payload?.settings && typeof payload.settings === 'object'
				? /** @type {Record<string, unknown>} */ (payload.settings)
				: null;

		return {
			settings: { webhookUrl: asString(settings?.webhookUrl) },
			policy: toPolicy(payload?.policy)
		};
	} catch {
		console.warn('[examshield] Pengaturan guru tidak dapat dimuat (jaringan).');
		return { settings: { webhookUrl: '' }, policy: toPolicy(null) };
	}
}
