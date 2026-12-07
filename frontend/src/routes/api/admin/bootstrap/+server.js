import { json } from '@sveltejs/kit';
import { listAccountsPublic } from '#lib/server/accounts.js';
import { databaseInfo, getSettings } from '#lib/server/store.js';

const NO_STORE = { 'cache-control': 'no-store' };

/**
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
 * Legacy-compatible bootstrap for the `/admin` page load. The former server
 * load rendered the admin login for anonymous and non-superadmin callers
 * instead of redirecting, so this read follows the same authorization shape.
 * Only a superadmin receives accounts, settings and database metadata; that
 * branch still returns an explicit allowlist so credentials or driver internals
 * cannot leak.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	const user = toSessionUser(locals.user);
	if (!locals.superadmin) {
		return json({ user, accounts: [], settings: null, database: null }, { headers: NO_STORE });
	}

	const [accounts, settings, database] = await Promise.all([
		listAccountsPublic(),
		getSettings(),
		databaseInfo()
	]);

	return json(
		{
			user,
			accounts,
			settings: {
				googleFormUrl: settings.googleFormUrl || '',
				webhookUrl: settings.webhookUrl || ''
			},
			database
		},
		{ headers: NO_STORE }
	);
}
