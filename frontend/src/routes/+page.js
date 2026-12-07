import { EXAM_POLICY } from '#lib/features/exams/exam-policy.js';

/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, hasForm:boolean }} PublicExam */

/**
 * @typedef {{ strikesBeforeLockdown:number, awayIgnoreMs:number, awayLockMs:number, maxViolationReasonLength:number, attemptResumeGraceMs:number, violationDedupeMs:number }} ExamPolicy
 */

/** @param {unknown} value @param {number} fallback */
function asNumber(value, fallback) {
	return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

/**
 * Keep only known numeric policy fields; anything else falls back to the
 * compiled defaults so a malformed response cannot disable proctoring.
 * @param {unknown} value
 * @returns {ExamPolicy}
 */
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
 * Keep only the fields the student page is allowed to render. The shared
 * `GET /api/exams` endpoint serves teacher-shaped exams (including PINs and
 * form URLs) when the request carries a teacher session, so this allowlist is
 * the boundary that keeps those secrets out of the page payload. It also means
 * /api/exams is never trusted to decide which fields are public.
 * @param {unknown} value
 * @returns {PublicExam[]}
 */
function toPublicExams(value) {
	if (!Array.isArray(value)) return [];
	return value
		.filter((exam) => exam && typeof exam === 'object' && typeof exam.id === 'string')
		.map((exam) => ({
			id: exam.id,
			subject: exam.subject,
			date: exam.date,
			startTime: exam.startTime,
			endTime: exam.endTime,
			duration: exam.duration,
			hasForm: Boolean(exam.hasForm)
		}));
}

/**
 * Universal load for the student home page. It fetches the same-origin public
 * exam list from the browser during CSR navigations (and through SvelteKit's
 * server fetch during today's SSR, until the SPA cutover lands).
 * @type {import('./$types').PageLoad}
 */
export async function load({ fetch }) {
	const [examsResult, policyResult] = await Promise.allSettled([
		fetch('/api/exams', {
			method: 'GET',
			headers: { accept: 'application/json' }
		}),
		fetch('/api/policy', {
			method: 'GET',
			headers: { accept: 'application/json' }
		})
	]);

	/** @type {PublicExam[]} */
	let exams = [];
	try {
		if (examsResult.status !== 'fulfilled') throw examsResult.reason;
		const response = examsResult.value;
		if (!response.ok) {
			// Never forward the error body: it may contain server details.
			console.warn(`[examshield] Daftar ujian tidak dapat dimuat (HTTP ${response.status}).`);
		} else {
			const payload = await response.json().catch(() => null);
			exams = toPublicExams(payload?.exams);
		}
	} catch {
		// Offline or an aborted request: render the normal empty state instead
		// of failing the whole page.
		console.warn('[examshield] Daftar ujian tidak dapat dimuat (jaringan).');
	}

	/** @type {ExamPolicy} */
	let policy = toPolicy(null);
	try {
		if (policyResult.status !== 'fulfilled') throw policyResult.reason;
		const response = policyResult.value;
		if (response.ok) {
			const payload = await response.json().catch(() => null);
			policy = toPolicy(payload?.policy);
		} else {
			console.warn(`[examshield] Kebijakan pengawasan tidak dapat dimuat (HTTP ${response.status}).`);
		}
	} catch {
		console.warn('[examshield] Kebijakan pengawasan tidak dapat dimuat (jaringan).');
	}

	return { exams, policy };
}
