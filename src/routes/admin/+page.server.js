import { listAccountsPublic } from '#lib/server/accounts.js';
import { databaseInfo, getSettings } from '#lib/server/store.js';

/** @type {import('./$types').PageServerLoad} */
export async function load({ locals }) {
	if (!locals.superadmin) {
		return {
			user: locals.user,
			accounts: [],
			settings: null,
			database: null
		};
	}

	const [accounts, settings, database] = await Promise.all([
		listAccountsPublic(),
		getSettings(),
		databaseInfo()
	]);

	return {
		user: locals.user,
		accounts,
		settings: {
			googleFormUrl: settings.googleFormUrl || '',
			webhookUrl: settings.webhookUrl || ''
		},
		database
	};
}
