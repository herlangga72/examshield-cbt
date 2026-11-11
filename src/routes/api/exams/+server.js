import { randomUUID } from 'node:crypto';
import { json } from '@sveltejs/kit';
import {
	addExam,
	getSettings,
	listPublicExams,
	listTeacherExams,
	toTeacherExam
} from '#lib/server/store.js';

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	const exams = locals.teacher ? await listTeacherExams() : await listPublicExams();
	return json({ exams });
}

/**
 * Create a new exam schedule. Teacher only.
 * @type {import('./$types').RequestHandler}
 */
export async function POST({ request, locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}

	/** @type {Record<string, unknown>} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const subject = String(body.subject ?? '').trim();
	const date = String(body.date ?? '').trim();
	const startTime = String(body.startTime ?? '').trim();
	const endTime = String(body.endTime ?? '').trim();
	const duration = Number(body.duration);
	const pin = String(body.pin ?? '').trim();
	const url = String(body.url ?? '').trim();

	if (!subject || subject.length > 120) {
		return json({ message: 'Mata pelajaran wajib diisi (maksimal 120 karakter).' }, { status: 400 });
	}
	if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) {
		return json({ message: 'Tanggal tidak valid.' }, { status: 400 });
	}
	if (!/^\d{2}:\d{2}$/.test(startTime) || !/^\d{2}:\d{2}$/.test(endTime)) {
		return json({ message: 'Jam mulai dan jam selesai tidak valid.' }, { status: 400 });
	}
	if (!Number.isInteger(duration) || duration < 1 || duration > 600) {
		return json({ message: 'Durasi harus antara 1 dan 600 menit.' }, { status: 400 });
	}
	if (!/^\d{4,6}$/.test(pin)) {
		return json({ message: 'PIN ujian harus 4-6 digit angka.' }, { status: 400 });
	}

	if (url) {
		try {
			const parsed = new URL(url);
			if (!['http:', 'https:'].includes(parsed.protocol)) throw new Error('protocol');
		} catch {
			return json({ message: 'Link Google Form tidak valid.' }, { status: 400 });
		}
	}

	/** @type {import('#lib/server/store.js').Exam} */
	const exam = {
		id: `exam_${randomUUID()}`,
		subject,
		date,
		startTime,
		endTime,
		duration,
		pin,
		url,
		// When no URL is supplied, the exam uses the global URL from settings / .env.
		usesGlobalUrl: !url
	};

	await addExam(exam);
	const settings = await getSettings();
	return json(toTeacherExam(exam, settings), { status: 201 });
}
