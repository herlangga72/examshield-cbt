import { json } from '@sveltejs/kit';
import { deleteAccount, updateAccount } from '#lib/server/accounts.js';
import { errorResponse, readJson, requireSuperadmin } from '#lib/server/http.js';

/** @type {import('./$types').RequestHandler} */
export async function PATCH({ params, request, locals }) {
	const denied = requireSuperadmin(locals);
	if (denied) return denied;
	if (!locals.user) return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });

	/** @type {Record<string, unknown>} */
	const body = await readJson(request);
	if (body instanceof Response) return body;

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
		return errorResponse(error);
	}
}

/** @type {import('./$types').RequestHandler} */
export async function DELETE({ params, locals }) {
	const denied = requireSuperadmin(locals);
	if (denied) return denied;
	if (!locals.user) return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });

	try {
		await deleteAccount(params.id, locals.user.id);
		return json({ ok: true });
	} catch (error) {
		return errorResponse(error);
	}
}
