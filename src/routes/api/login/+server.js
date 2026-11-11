import { json } from '@sveltejs/kit';
import { setSessionCookie, verifyAccountCredentials } from '#lib/server/auth.js';
import { consume, rateKey, reset } from '#lib/server/rate-limit.js';
import { clientAddress, rateLimitResponse } from '#lib/server/request.js';

const WINDOW_MS = 10 * 60 * 1000;

/** @type {import('./$types').RequestHandler} */
export async function POST(event) {
	const { request, cookies } = event;
	const ip = clientAddress(event);

	const ipKey = rateKey(ip, 'login');
	const ipLimit = consume(ipKey, 20, WINDOW_MS);
	if (!ipLimit.allowed) return rateLimitResponse(ipLimit.retryAfter);

	/** @type {{ username?: unknown, password?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const username = String(body.username ?? '').trim();
	const password = String(body.password ?? '');

	const userKey = rateKey(ip, `login-user:${username.toLowerCase()}`);
	const userLimit = consume(userKey, 5, WINDOW_MS);
	if (!userLimit.allowed) return rateLimitResponse(userLimit.retryAfter);

	const account = await verifyAccountCredentials(username, password);
	if (!account) {
		return json({ message: 'Username atau Password Guru Salah!' }, { status: 401 });
	}

	reset(ipKey);
	reset(userKey);

	setSessionCookie(cookies, account);
	return json({
		ok: true,
		user: { id: account.id, username: account.username, role: account.role }
	});
}
