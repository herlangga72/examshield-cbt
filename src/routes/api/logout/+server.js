import { json } from '@sveltejs/kit';
import { clearSessionCookie } from '#lib/server/auth.js';

/** @type {import('./$types').RequestHandler} */
export function POST({ cookies }) {
	clearSessionCookie(cookies);
	return json({ ok: true });
}
