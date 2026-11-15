/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, hasForm:boolean }} PublicExam */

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
	try {
		const response = await fetch('/api/exams', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (!response.ok) {
			// Never forward the error body: it may contain server details.
			console.warn(`[examshield] Daftar ujian tidak dapat dimuat (HTTP ${response.status}).`);
			return { exams: [] };
		}

		const payload = await response.json().catch(() => null);
		return { exams: toPublicExams(payload?.exams) };
	} catch {
		// Offline or an aborted request: render the normal empty state instead
		// of failing the whole page.
		console.warn('[examshield] Daftar ujian tidak dapat dimuat (jaringan).');
		return { exams: [] };
	}
}
