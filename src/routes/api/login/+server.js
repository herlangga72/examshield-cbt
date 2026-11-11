import { json } from '@sveltejs/kit';
import { setSessionCookie, verifyAccountCredentials } from '#lib/server/auth.js';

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

	const account = await verifyAccountCredentials(username, password);
	if (!account) {
		return json({ message: 'Username atau Password Guru Salah!' }, { status: 401 });
	}

	setSessionCookie(cookies, account);
	return json({
		ok: true,
		user: { id: account.id, username: account.username, role: account.role }
	});
}
