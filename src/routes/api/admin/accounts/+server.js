import { json } from '@sveltejs/kit';
import { createAccount, listAccountsPublic } from '#lib/server/accounts.js';

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	if (!locals.superadmin) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}
	return json({ accounts: await listAccountsPublic() });
}

/** @type {import('./$types').RequestHandler} */
export async function POST({ request, locals }) {
	if (!locals.superadmin) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}

	/** @type {{ username?: unknown, password?: unknown, role?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	try {
		const account = await createAccount({
			username: String(body.username ?? ''),
			password: String(body.password ?? ''),
			role: body.role === 'superadmin' ? 'superadmin' : 'teacher'
		});
		return json({ account }, { status: 201 });
	} catch (error) {
		return json(
			{ message: error instanceof Error ? error.message : 'Gagal membuat akun.' },
			{ status: 400 }
		);
	}
}
