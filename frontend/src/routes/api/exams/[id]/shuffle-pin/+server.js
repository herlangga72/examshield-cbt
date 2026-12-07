import { json } from '@sveltejs/kit';
import { requireTeacher } from '#lib/server/http.js';
import { getSettings, shuffleExamPin, toTeacherExam } from '#lib/server/store.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ params, locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	const updated = await shuffleExamPin(params.id);
	if (!updated) {
		return json({ message: 'Jadwal ujian tidak ditemukan.' }, { status: 404 });
	}

	const settings = await getSettings();
	return json({ exam: toTeacherExam(updated, settings) });
}
