import { json } from '@sveltejs/kit';
import { clearTeacherCookie } from '#lib/server/auth.js';

/** @type {import('./$types').RequestHandler} */
export function POST({ cookies }) {
	clearTeacherCookie(cookies);
	return json({ ok: true });
}
