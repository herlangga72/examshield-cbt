import { json } from '@sveltejs/kit';

/**
 * Project the session resolved by hooks down to the public contract. Account
 * hashes, session versions and any future internal fields must never reach the
 * browser.
 * @param {unknown} value
 * @returns {{ id:string, username:string, role:string } | null}
 */
function toSessionUser(value) {
	if (!value || typeof value !== 'object') return null;
	const candidate = /** @type {Record<string, unknown>} */ (value);
	if (typeof candidate.id !== 'string' || candidate.id === '') return null;
	if (typeof candidate.username !== 'string' || candidate.username === '') return null;
	if (typeof candidate.role !== 'string' || candidate.role === '') return null;
	return { id: candidate.id, username: candidate.username, role: candidate.role };
}

/**
 * Session probe for CSR loads. Mirrors the Rust contract: an anonymous or
 * invalid session returns `200 {user:null}` rather than an auth error so the
 * client can distinguish "not signed in" from a failed request.
 * @type {import('./$types').RequestHandler}
 */
export function GET({ locals }) {
	return json(
		{ user: toSessionUser(locals.user) },
		{ headers: { 'cache-control': 'no-store' } }
	);
}
