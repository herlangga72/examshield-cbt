import { json } from '@sveltejs/kit';
import { requireTeacher } from '#lib/server/http.js';
import { deleteExam } from '#lib/server/store.js';

/** @type {import('./$types').RequestHandler} */
export async function DELETE({ params, locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	const removed = await deleteExam(params.id);
	if (!removed) {
		return json({ message: 'Jadwal ujian tidak ditemukan.' }, { status: 404 });
	}

	return json({ ok: true });
}
