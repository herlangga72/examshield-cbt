/** @param {unknown} value */
function asString(value) {
	return typeof value === 'string' ? value : '';
}

/** @param {unknown} value */
function asNullableString(value) {
	return typeof value === 'string' ? value : null;
}

/** @param {unknown} value */
function asNumber(value) {
	return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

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
 * @param {unknown} value
 */
function toPublicAccount(value) {
	if (!value || typeof value !== 'object') return null;
	const account = /** @type {Record<string, unknown>} */ (value);
	if (typeof account.id !== 'string' || account.id === '') return null;
	if (typeof account.username !== 'string' || account.username === '') return null;
	return {
		id: account.id,
		username: account.username,
		role: asString(account.role),
		assignedRoom: asString(account.assignedRoom),
		active: account.active === true,
		createdAt: asString(account.createdAt),
		updatedAt: asString(account.updatedAt)
	};
}

/** @param {unknown} value */
function toSettings(value) {
	if (!value || typeof value !== 'object') return null;
	const settings = /** @type {Record<string, unknown>} */ (value);
	return {
		googleFormUrl: asString(settings.googleFormUrl),
		webhookUrl: asString(settings.webhookUrl)
	};
}

/**
 * @param {unknown} value
 * @returns {DatabaseInfo | null}
 */
function toDatabase(value) {
	if (!value || typeof value !== 'object') return null;
	const database = /** @type {Record<string, unknown>} */ (value);
	/** @type {DatabaseInfo} */
	const allowed = {
		driver: asString(database.driver),
		driverOverride: asNullableString(database.driverOverride),
		firebaseConfigured: database.firebaseConfigured === true
	};
	if (typeof database.dataDir === 'string') allowed.dataDir = database.dataDir;
	if (typeof database.projectId === 'string') allowed.projectId = database.projectId;
	return allowed;
}

const EMPTY = { user: null, accounts: [], settings: null, database: null };

/**
 * @typedef {{ id:string, username:string, role:string }} SessionUser
 * @typedef {{ id:string, username:string, role:string, assignedRoom:string, active:boolean, createdAt:string, updatedAt:string }} PublicAccount
 * @typedef {{ googleFormUrl:string, webhookUrl:string }} AdminSettings
 * @typedef {{ driver:string, driverOverride:string|null, firebaseConfigured:boolean, dataDir?:string, projectId?:string }} DatabaseInfo
 * @typedef {{ user: SessionUser|null, accounts: PublicAccount[], settings: AdminSettings|null, database: DatabaseInfo|null }} AdminData
 */

/**
 * Universal load for the superadmin page. It fetches the same-origin bootstrap
 * read during CSR and applies a field allowlist so a future response change
 * cannot leak password hashes, session versions or driver credentials.
 * @type {import('./$types').PageLoad}
 * @returns {Promise<AdminData>}
 */
export async function load({ fetch }) {
	try {
		const response = await fetch('/api/admin/bootstrap', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (!response.ok) {
			console.warn(`[examshield] Bootstrap admin tidak dapat dimuat (HTTP ${response.status}).`);
			return { ...EMPTY };
		}

		const payload = await response.json().catch(() => null);
		if (!payload || typeof payload !== 'object') return { ...EMPTY };

		/** @type {unknown[]} */
		const rawAccounts = Array.isArray(payload.accounts) ? payload.accounts : [];
		const accounts = rawAccounts.map(toPublicAccount).filter((account) => account !== null);

		return {
			user: toSessionUser(payload.user),
			accounts,
			settings: toSettings(payload.settings),
			database: toDatabase(payload.database)
		};
	} catch {
		console.warn('[examshield] Bootstrap admin tidak dapat dimuat (jaringan).');
		return { ...EMPTY };
	}
}
