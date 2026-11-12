import { json } from '@sveltejs/kit';
import { createAccount, listAccountsPublic } from '#lib/server/accounts.js';
import { errorResponse, readJson, requireSuperadmin } from '#lib/server/http.js';

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	const denied = requireSuperadmin(locals);
	if (denied) return denied;
	return json({ accounts: await listAccountsPublic() });
}

/** @type {import('./$types').RequestHandler} */
export async function POST({ request, locals }) {
	const denied = requireSuperadmin(locals);
	if (denied) return denied;

	/** @type {{ username?: unknown, password?: unknown, role?: unknown }} */
	const body = await readJson(request);
	if (body instanceof Response) return body;

	const role = body.role === undefined ? 'teacher' : String(body.role);
	if (role !== 'teacher' && role !== 'superadmin') {
		return json({ message: 'Role tidak valid.' }, { status: 400 });
	}

	try {
		const account = await createAccount({
			username: String(body.username ?? ''),
			password: String(body.password ?? ''),
			role
		});
		return json({ account }, { status: 201 });
	} catch (error) {
		return errorResponse(error);
	}
}
