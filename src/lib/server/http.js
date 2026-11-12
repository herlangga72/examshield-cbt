import { json } from '@sveltejs/kit';
import { AppError } from './errors.js';

/** @param {any} locals */
export function requireTeacher(locals) {
	if (!locals.teacher) return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	return null;
}

/** @param {any} locals */
export function requireSuperadmin(locals) {
	if (!locals.superadmin) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}
	return null;
}

/** @param {Request} request */
export async function readJson(request) {
	try {
		return await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}
}

/** @param {unknown} error */
export function errorResponse(error) {
	if (error instanceof AppError) {
		return json({ message: error.message, code: error.code }, { status: error.status });
	}
	console.error('[examshield] Unhandled API error:', error);
	return json({ message: 'Terjadi kesalahan pada server.' }, { status: 500 });
}
