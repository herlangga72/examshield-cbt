/** @param {unknown} value */
function asString(value) {
	return typeof value === 'string' ? value : '';
}

/** @param {unknown} value */
function asNumber(value) {
	return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

/** @param {unknown} value */
function toTeacherExam(value) {
	if (!value || typeof value !== 'object') return null;
	const exam = /** @type {Record<string, unknown>} */ (value);
	if (typeof exam.id !== 'string' || exam.id === '') return null;
	return {
		id: exam.id,
		subject: asString(exam.subject),
		date: asString(exam.date),
		startTime: asString(exam.startTime),
		endTime: asString(exam.endTime),
		duration: asNumber(exam.duration),
		hasForm: exam.hasForm === true,
		pin: asString(exam.pin),
		url: asString(exam.url),
		usesGlobalUrl: exam.usesGlobalUrl !== false
	};
}

/**
 * @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, hasForm:boolean, pin:string, url:string, usesGlobalUrl:boolean }} TeacherExam
 * @typedef {{ exams:TeacherExam[], today:string }} TeacherExamsData
 */

/**
 * Universal load for the teacher exam management page. The endpoint is
 * teacher-only; this allowlist keeps any future internal exam field out of the
 * page payload while preserving the PIN and URL the management UI needs.
 * @type {import('./$types').PageLoad}
 * @returns {Promise<TeacherExamsData>}
 */
export async function load({ fetch }) {
	try {
		const response = await fetch('/api/teacher/exams', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (!response.ok) {
			console.warn(`[examshield] Jadwal guru tidak dapat dimuat (HTTP ${response.status}).`);
			return { exams: [], today: '' };
		}

		const payload = await response.json().catch(() => null);
		/** @type {unknown[]} */
		const rawExams = Array.isArray(payload?.exams) ? payload.exams : [];
		const exams = rawExams.map(toTeacherExam).filter((exam) => exam !== null);

		return { exams, today: asString(payload?.today) };
	} catch {
		console.warn('[examshield] Jadwal guru tidak dapat dimuat (jaringan).');
		return { exams: [], today: '' };
	}
}
