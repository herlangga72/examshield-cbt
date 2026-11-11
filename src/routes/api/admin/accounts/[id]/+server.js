import { json } from '@sveltejs/kit';
import { deleteAccount, updateAccount } from '#lib/server/accounts.js';

/** @type {import('./$types').RequestHandler} */
export async function PATCH({ params, request, locals }) {
	if (!locals.superadmin || !locals.user) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}

	/** @type {Record<string, unknown>} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	/** @type {{ username?: string, password?: string, role?: 'teacher'|'superadmin', active?: boolean }} */
	const patch = {};
	if (body.username !== undefined) patch.username = String(body.username);
	if (body.password !== undefined && String(body.password).length > 0) {
		patch.password = String(body.password);
	}
	if (body.role !== undefined) {
		patch.role = body.role === 'superadmin' ? 'superadmin' : 'teacher';
	}
	if (body.active !== undefined) patch.active = body.active === true;

	try {
		const account = await updateAccount(params.id, patch, locals.user.id);
		if (!account) return json({ message: 'Akun tidak ditemukan.' }, { status: 404 });
		return json({ account });
	} catch (error) {
		return json(
			{ message: error instanceof Error ? error.message : 'Gagal memperbarui akun.' },
			{ status: 400 }
		);
	}
}

/** @type {import('./$types').RequestHandler} */
export async function DELETE({ params, locals }) {
	if (!locals.superadmin || !locals.user) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}

	try {
		await deleteAccount(params.id, locals.user.id);
		return json({ ok: true });
	} catch (error) {
		return json(
			{ message: error instanceof Error ? error.message : 'Gagal menghapus akun.' },
			{ status: 400 }
		);
	}
}
