import { json } from '@sveltejs/kit';
import { verifyPin } from '#lib/server/auth.js';
import { AttemptError, startAttempt, toClientAttempt } from '#lib/server/attempts.js';
import { consume, rateKey, reset } from '#lib/server/rate-limit.js';
import { clientAddress, rateLimitResponse } from '#lib/server/request.js';
import {
	examUrl,
	findExam,
	getSettings,
	toPublicExam
} from '#lib/server/store.js';

const WINDOW_MS = 5 * 60 * 1000;
const MAX_ATTEMPTS = 8;

/** @type {import('./$types').RequestHandler} */
export async function POST(event) {
	const { params, request } = event;
	const ip = clientAddress(event);
	const key = rateKey(ip, `exam-unlock:${params.id}`);
	const limit = consume(key, MAX_ATTEMPTS, WINDOW_MS);
	if (!limit.allowed) return rateLimitResponse(limit.retryAfter);

	const exam = await findExam(params.id);
	if (!exam) {
		return json({ message: 'Jadwal ujian tidak ditemukan.' }, { status: 404 });
	}

	/** @type {{ pin?: unknown, studentName?: unknown, nisn?: unknown, clientId?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const pin = String(body.pin ?? '').trim();
	const studentName = String(body.studentName ?? '').trim().slice(0, 120);
	const nisn = String(body.nisn ?? '').trim().slice(0, 40);
	const clientId = String(body.clientId ?? '').trim().slice(0, 80);

	if (!studentName || !nisn) {
		return json({ message: 'Nama dan NISN wajib diisi.' }, { status: 400 });
	}
	if (clientId.length < 8) {
		return json({ message: 'Identitas perangkat tidak valid.' }, { status: 400 });
	}
	if (!verifyPin(pin, exam.pin)) {
		return json({ message: 'PIN ujian salah! Silakan tanyakan kepada pengawas/guru.' }, { status: 403 });
	}

	reset(key);

	try {
		const { attempt, resumed } = await startAttempt({ exam, studentName, nisn, clientId });
		const url = await examUrl(exam);
		if (!url) {
			return json(
				{ message: 'URL Google Form belum dikonfigurasi. Atur dari dashboard superadmin.' },
				{ status: 500 }
			);
		}

		const settings = await getSettings();
		return json({
			ok: true,
			resumed,
			url,
			exam: toPublicExam(exam, settings),
			attempt: toClientAttempt(attempt),
			serverNow: Date.now()
		});
	} catch (error) {
		if (error instanceof AttemptError) {
			return json({ message: error.message, code: error.code }, { status: error.status });
		}
		throw error;
	}
}
