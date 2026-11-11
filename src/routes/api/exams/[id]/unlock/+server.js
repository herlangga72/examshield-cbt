import { json } from '@sveltejs/kit';
import { examUrl, findExam } from '#lib/server/store.js';

/**
 * Validate the exam PIN and only then reveal the (server-only) Google Form URL.
 * @type {import('./$types').RequestHandler}
 */
export async function POST({ params, request }) {
	const exam = findExam(params.id);
	if (!exam) {
		return json({ message: 'Jadwal ujian tidak ditemukan.' }, { status: 404 });
	}

	/** @type {{ pin?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const pin = String(body.pin ?? '').trim();
	if (!pin || pin !== String(exam.pin)) {
		return json({ message: 'PIN ujian salah! Silakan tanyakan kepada pengawas/guru.' }, { status: 403 });
	}

	const url = examUrl(exam);
	if (!url) {
		return json(
			{ message: 'URL Google Form belum dikonfigurasi. Isi GOOGLE_FORM_URL di file .env.' },
			{ status: 500 }
		);
	}

	return json({ url });
}
