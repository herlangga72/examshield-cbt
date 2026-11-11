import { json } from '@sveltejs/kit';
import { setTeacherCookie, verifyTeacherLogin } from '#lib/server/auth.js';

/** @type {import('./$types').RequestHandler} */
export async function POST({ request, cookies }) {
	/** @type {{ username?: unknown, password?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const username = String(body.username ?? '');
	const password = String(body.password ?? '');

	if (!verifyTeacherLogin(username, password)) {
		return json({ message: 'Username atau Password Guru Salah!' }, { status: 401 });
	}

	setTeacherCookie(cookies);
	return json({ ok: true });
}
