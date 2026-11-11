import { json } from '@sveltejs/kit';
import { getSettings, shuffleExamPin, toTeacherExam } from '#lib/server/store.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ params, locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}

	const updated = await shuffleExamPin(params.id);
	if (!updated) {
		return json({ message: 'Jadwal ujian tidak ditemukan.' }, { status: 404 });
	}

	const settings = await getSettings();
	return json({ exam: toTeacherExam(updated, settings) });
}
