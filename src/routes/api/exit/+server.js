import { json } from '@sveltejs/kit';
import { verifyExitPin } from '#lib/server/auth.js';

/**
 * Verifies the supervisor PIN used to end an exam or release a lockdown.
 * @type {import('./$types').RequestHandler}
 */
export async function POST({ request }) {
	/** @type {{ pin?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const pin = String(body.pin ?? '').trim();
	if (!verifyExitPin(pin)) {
		return json({ message: 'PIN Guru Salah! Konfirmasi dengan pengawas Anda.' }, { status: 401 });
	}

	return json({ ok: true });
}
