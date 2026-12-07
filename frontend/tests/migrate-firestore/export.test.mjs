import assert from 'node:assert/strict';
import { chmod, mkdtemp, readdir, readFile, stat, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { loadSnapshot } from '../../../scripts/migrate-firestore/lib/snapshot.mjs';
import { transformSnapshot } from '../../../scripts/migrate-firestore/lib/transform.mjs';
import {
	EXPORT_CONFIRMATION,
	REHEARSAL_READ_TIME_MAX_AGE_MS,
	createFirestoreReadClient,
	exportSnapshot,
	formatExportSummary,
	main,
	normaliseRehearsalReadTime,
	parseExportArgs,
	readAccessTokenFile
} from '../../../scripts/migrate-firestore/export.mjs';
import { FIXTURE_PATH } from './helpers.mjs';

const PROJECT = 'synthetic-project';
const DATABASE = '(default)';
const ENDPOINT = 'https://firestore.googleapis.com/v1';
const ROOT = `projects/${PROJECT}/databases/${DATABASE}/documents`;
const TOKEN = 'ya29.synthetic-access-token-not-real-000000';

/** @param {number} status @param {unknown} body */
function mockResponse(status, body) {
	return {
		ok: status >= 200 && status < 300,
		status,
		headers: { get: () => null },
		async json() {
			return body;
		},
		async text() {
			return typeof body === 'string' ? body : JSON.stringify(body);
		}
	};
}

/** @param {unknown} value */
function toTyped(value) {
	if (value === null || value === undefined) return { nullValue: null };
	if (typeof value === 'boolean') return { booleanValue: value };
	if (typeof value === 'number') {
		return Number.isInteger(value) ? { integerValue: String(value) } : { doubleValue: value };
	}
	if (typeof value === 'string') return { stringValue: value };
	if (Array.isArray(value)) return { arrayValue: { values: value.map(toTyped) } };
	if (typeof value === 'object') {
		return { mapValue: { fields: typedFields(/** @type {Record<string, unknown>} */ (value)) } };
	}
	throw new Error('unsupported synthetic value');
}

/**
 * @param {Record<string, unknown>} plain
 * @param {Record<string, unknown>} overrides pre-encoded Firestore typed values
 */
function typedFields(plain, overrides = {}) {
	/** @type {Record<string, unknown>} */
	const fields = {};
	for (const [key, value] of Object.entries(plain)) {
		if (key === 'id' || key === '_id' || key === 'documentId') continue;
		fields[key] = toTyped(value);
	}
	for (const [key, value] of Object.entries(overrides)) fields[key] = value;
	return fields;
}

/**
 * @param {string} collection
 * @param {string} id
 * @param {Record<string, unknown>} plain
 * @param {Record<string, unknown>} [overrides]
 */
function restDoc(collection, id, plain, overrides = {}) {
	return {
		name: `${ROOT}/${collection}/${id}`,
		fields: typedFields(plain, overrides),
		createTime: '2026-11-10T00:00:00.000000Z',
		updateTime: '2026-11-10T00:00:00.000000Z'
	};
}

/** @param {Array<{token?: string} & Record<string, unknown>>} pages @param {string | null} token */
function pickPage(pages, token) {
	if (!token) return pages[0];
	const page = pages.find((candidate) => candidate.token === token);
	assert.ok(page, `unexpected synthetic page token ${token}`);
	return page;
}

/**
 * @param {{
 *   rootPages?: Array<Record<string, unknown>>,
 *   documentPages?: Record<string, Array<Record<string, unknown>>>,
 *   collectionIdPages?: Record<string, Array<Record<string, unknown>>>,
 *   onRequest?: (request: {method: string, path: string, body: any, calls: number}) => {status: number, body: unknown} | null
 * }} options
 */
function createMockFirestore(options = {}) {
	const rootPages = options.rootPages ?? [
		{ collectionIds: ['accounts', 'exams', 'attempts', 'logs', 'settings'] }
	];
	const documentPages = options.documentPages ?? {};
	const collectionIdPages = options.collectionIdPages ?? {};
	/** @type {Array<{method: string, url: string, path: string, query: Record<string, string>, body: any, headers: Record<string, string>}>} */
	const calls = [];

	/** @type {typeof fetch} */
	async function fetchImpl(input, init = {}) {
		const url = new URL(String(input));
		const method = init.method ?? 'GET';
		const path = decodeURIComponent(url.pathname)
			.replace(/^\/v1\//, '')
			.replace(/^\//, '');
		const headers = /** @type {Record<string, string>} */ (init.headers ?? {});
		const body = typeof init.body === 'string' ? JSON.parse(init.body) : null;
		calls.push({ method, url: url.toString(), path, query: Object.fromEntries(url.searchParams), body, headers });

		const injected = options.onRequest?.({ method, path, body, calls: calls.length });
		if (injected) return mockResponse(injected.status, injected.body);

		if (path.endsWith(':listCollectionIds')) {
			const parent = path.slice(0, -':listCollectionIds'.length);
			const pages =
				parent === ROOT
					? rootPages
					: collectionIdPages[parent] ?? [{ collectionIds: [] }];
			const page = pickPage(pages, body?.pageToken ?? null);
			return mockResponse(200, page);
		}

		const documentsPrefix = `${ROOT}/`;
		assert.ok(path.startsWith(documentsPrefix), `unexpected document path ${path}`);
		const collection = path.slice(documentsPrefix.length);
		assert.equal(collection.includes('/'), false, 'unexpected nested document listing');
		const pages = documentPages[collection] ?? [{ documents: [] }];
		const page = pickPage(pages, url.searchParams.get('pageToken'));
		return mockResponse(200, page);
	}

	return { fetchImpl, calls };
}

/** @param {() => Promise<number>} action */
async function captureConsole(action) {
	const logs = [];
	const errors = [];
	const originalLog = console.log;
	const originalError = console.error;
	console.log = (...values) => logs.push(values.join(' '));
	console.error = (...values) => errors.push(values.join(' '));
	try {
		const code = await action();
		return { code, stdout: logs.join('\n'), stderr: errors.join('\n') };
	} finally {
		console.log = originalLog;
		console.error = originalError;
	}
}

/** @param {string} directory @param {string} token */
async function writeTokenFile(directory, token = TOKEN) {
	const path = join(directory, 'access-token');
	await writeFile(path, `${token}\n`, { mode: 0o600 });
	await chmod(path, 0o600);
	return path;
}

/** @param {Record<string, unknown>} fields */
function accountFields(overrides = {}) {
	return {
		username: 'guru_uji',
		passwordHash: '$argon2id$v=19$m=19456,t=2,p=1$c3ludGhldGljc2FsdA$aGFzaGhhc2hoYXNoaGFzaGhhc2g',
		role: 'teacher',
		active: true,
		sessionVersion: 0,
		createdAt: '2026-11-10T00:00:00.000Z',
		updatedAt: '2026-11-10T00:00:00.000Z',
		...overrides
	};
}

function examFields() {
	return {
		subject: 'Informatika',
		date: '2026-11-16',
		startTime: '07:00',
		endTime: '09:00',
		duration: 60,
		pin: '1234',
		url: '',
		usesGlobalUrl: true,
		createdAt: '2026-11-10T00:00:00.000Z',
		updatedAt: '2026-11-10T00:00:00.000Z'
	};
}

function attemptFields() {
	return {
		examId: 'exam_1',
		subject: 'Informatika',
		studentName: 'Siswa Sintetis',
		nisn: '0000000099',
		clientId: 'client-synthetic-test',
		status: 'active',
		startedAt: '2026-11-16T00:00:00.000Z',
		deadline: 1763258400000,
		violations: 0,
		strikes: 0,
		unlockCount: 0,
		unlockCode: '123456',
		unlockCodeUpdatedAt: null,
		lastUnlockAt: null,
		resumeCount: 0,
		lastResumeAt: '2026-11-16T00:00:00.000Z',
		lastViolationAt: null,
		lastViolationReason: null,
		endedAt: null,
		exitReason: null,
		extensionCount: 0,
		extendedMs: 0,
		lastExtendedAt: null,
		lastExtensionReason: null,
		resumeAfterExtension: false,
		createdAt: '2026-11-16T00:00:00.000Z',
		updatedAt: '2026-11-16T00:00:00.000Z'
	};
}

function logFields() {
	return {
		attemptId: 'attempt_1',
		kind: 'violation',
		violationType: 'Memuat ulang halaman ujian',
		totalViolations: 1,
		studentName: 'Siswa Sintetis',
		nisn: '0000000099',
		subject: 'Informatika',
		timestamp: '16/11/2026, 07.00.00',
		createdAt: '2026-11-16T00:00:00.000Z'
	};
}

/** @param {Record<string, unknown>} fields */
function settingsFields(fields = {}) {
	return {
		googleFormUrl: '',
		webhookUrl: '',
		initialized: true,
		updatedAt: '2026-11-12T10:00:00.000Z',
		...fields
	};
}

test('pages collections, preserves typed values, and stays migration-compatible', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const accountsPage1 = [
		restDoc('accounts', 'acc_1', accountFields(), {
			createdAt: { timestampValue: '2026-11-10T00:00:00.000Z' },
			active: { booleanValue: true },
			sessionVersion: { integerValue: '0' }
		})
	];
	const accountsPage2 = [restDoc('accounts', 'acc_2', accountFields({ username: 'guru_dua' }))];

	const mock = createMockFirestore({
		rootPages: [
			{ collectionIds: ['accounts', 'exams'], nextPageToken: 'root-page-2' },
			{ token: 'root-page-2', collectionIds: ['attempts', 'logs', 'settings'] }
		],
		documentPages: {
			accounts: [
				{ documents: accountsPage1, nextPageToken: 'accounts-page-2' },
				{ token: 'accounts-page-2', documents: accountsPage2 }
			],
			exams: [{ documents: [restDoc('exams', 'exam_1', examFields())] }],
			attempts: [{ documents: [restDoc('attempts', 'attempt_1', attemptFields())] }],
			logs: [{ documents: [restDoc('logs', 'log_1', logFields())] }],
			settings: [{ documents: [restDoc('settings', 'portal', settingsFields())] }]
		}
	});

	const result = await exportSnapshot({
		projectId: PROJECT,
		databaseId: DATABASE,
		outPath: out,
		accessToken: TOKEN,
		confirmation: EXPORT_CONFIRMATION,
		endpoint: ENDPOINT,
		fetchImpl: mock.fetchImpl,
		now: () => new Date('2026-11-16T00:00:00.000Z')
	});

	assert.deepEqual(result.counts, {
		accounts: 2,
		exams: 1,
		attempts: 1,
		logs: 1,
		settings: 1
	});
	assert.equal(result.totalDocuments, 6);
	assert.equal(result.exportedAt, '2026-11-16T00:00:00.000Z');

	const info = await stat(out);
	assert.equal(info.mode & 0o777, 0o600, 'snapshot must be owner-only');
	assert.deepEqual(await readdir(directory), ['snapshot.json'], 'no temp files may remain');

	const text = await readFile(out, 'utf8');
	assert.equal(text.includes(TOKEN), false, 'access token must never be written');
	const snapshot = JSON.parse(text);
	assert.equal(snapshot.formatVersion, 1);
	assert.equal(snapshot.projectId, PROJECT);
	assert.equal(snapshot.metadata.databaseId, DATABASE);
	assert.equal(snapshot.metadata.writeFreezeConfirmed, true);
	assert.equal(snapshot.metadata.subcollectionAudit, 'complete');
	assert.equal(snapshot.settings, undefined, 'settings belongs under collections');
	assert.deepEqual(snapshot.metadata.collectionsPresent, [
		'accounts',
		'attempts',
		'exams',
		'logs',
		'settings'
	]);

	const first = snapshot.collections.accounts[0];
	assert.deepEqual(first.fields.createdAt, { timestampValue: '2026-11-10T00:00:00.000Z' });
	assert.deepEqual(first.fields.role, { stringValue: 'teacher' });
	assert.deepEqual(first.fields.active, { booleanValue: true });
	assert.deepEqual(first.fields.sessionVersion, { integerValue: '0' });
	assert.equal(first.createTime, '2026-11-10T00:00:00.000000Z');

	// Root and document pagination used documented page tokens and pageSize.
	const rootCalls = mock.calls.filter((call) => call.path.endsWith(':listCollectionIds') && call.path === `${ROOT}:listCollectionIds`);
	assert.equal(rootCalls.length, 2);
	assert.equal(rootCalls[0].body.pageSize, 300);
	assert.equal(rootCalls[0].body.pageToken, undefined);
	assert.equal(rootCalls[1].body.pageToken, 'root-page-2');
	const accountsCalls = mock.calls.filter(
		(call) => call.method === 'GET' && call.path === `${ROOT}/accounts`
	);
	assert.equal(accountsCalls.length, 2);
	assert.equal(accountsCalls[0].query.pageSize, '300');
	assert.equal(accountsCalls[1].query.pageToken, 'accounts-page-2');
	assert.ok(mock.calls.every((call) => call.headers.Authorization === `Bearer ${TOKEN}`));

	// The generated file loads and validates with the existing migration tool.
	const loaded = await loadSnapshot(out);
	assert.deepEqual(
		loaded.documents.accounts.map((document) => document.id),
		['acc_1', 'acc_2']
	);
	const plan = transformSnapshot(loaded, {});
	assert.deepEqual(plan.errors, []);
	assert.equal(plan.rows.accounts.length, 2);
	assert.equal(plan.rows.settings.length, 1);
});

test('rejects unknown root collections before reading documents', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const mock = createMockFirestore({
		rootPages: [
			{ collectionIds: ['accounts', 'exams', 'attempts', 'logs', 'settings', 'secrets'] }
		]
	});

	await assert.rejects(
		exportSnapshot({
			projectId: PROJECT,
			databaseId: DATABASE,
			outPath: out,
			accessToken: TOKEN,
			confirmation: EXPORT_CONFIRMATION,
			endpoint: ENDPOINT,
			fetchImpl: mock.fetchImpl
		}),
		(error) => {
			assert.equal(error.code, 'unknown-collection');
			assert.match(error.message, /secrets/);
			return true;
		}
	);
	assert.equal(mock.calls.length, 1, 'must abort before listing documents');
	await assert.rejects(stat(out), { code: 'ENOENT' });
});

test('rejects subcollections instead of silently omitting them', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const document = restDoc('accounts', 'acc_private_1', accountFields());
	const mock = createMockFirestore({
		documentPages: {
			accounts: [{ documents: [document] }]
		},
		collectionIdPages: {
			[`${ROOT}/accounts/acc_private_1`]: [{ collectionIds: ['notes'] }]
		}
	});

	await assert.rejects(
		exportSnapshot({
			projectId: PROJECT,
			databaseId: DATABASE,
			outPath: out,
			accessToken: TOKEN,
			confirmation: EXPORT_CONFIRMATION,
			endpoint: ENDPOINT,
			fetchImpl: mock.fetchImpl
		}),
		(error) => {
			assert.equal(error.code, 'subcollection-detected');
			assert.match(error.message, /accounts/);
			assert.equal(error.message.includes('acc_private_1'), false, 'document id must not be logged');
			return true;
		}
	);
	await assert.rejects(stat(out), { code: 'ENOENT' });
});

test('rejects unknown settings documents', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const mock = createMockFirestore({
		documentPages: {
			settings: [{ documents: [restDoc('settings', 'not-portal', settingsFields())] }]
		}
	});

	await assert.rejects(
		exportSnapshot({
			projectId: PROJECT,
			databaseId: DATABASE,
			outPath: out,
			accessToken: TOKEN,
			confirmation: EXPORT_CONFIRMATION,
			endpoint: ENDPOINT,
			fetchImpl: mock.fetchImpl
		}),
		(error) => {
			assert.equal(error.code, 'unexpected-settings-document');
			assert.equal(error.message.includes('not-portal'), false);
			return true;
		}
	);
});

test('refuses to overwrite an existing snapshot without making a request', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	await writeFile(out, 'keep-me', 'utf8');
	const mock = createMockFirestore();

	await assert.rejects(
		exportSnapshot({
			projectId: PROJECT,
			databaseId: DATABASE,
			outPath: out,
			accessToken: TOKEN,
			confirmation: EXPORT_CONFIRMATION,
			endpoint: ENDPOINT,
			fetchImpl: mock.fetchImpl
		}),
		{ code: 'output-exists' }
	);
	assert.equal(await readFile(out, 'utf8'), 'keep-me');
	assert.equal(mock.calls.length, 0);
	assert.deepEqual(await readdir(directory), ['snapshot.json']);
});

test('requires the write-freeze attestation', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const mock = createMockFirestore();

	await assert.rejects(
		exportSnapshot({
			projectId: PROJECT,
			databaseId: DATABASE,
			outPath: out,
			accessToken: TOKEN,
			confirmation: 'writes-are-probably-fine',
			endpoint: ENDPOINT,
			fetchImpl: mock.fetchImpl
		}),
		{ code: 'write-freeze-not-confirmed' }
	);
	assert.equal(mock.calls.length, 0);
});

test('retries transient HTTP failures without logging response bodies', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	let attempts = 0;
	const mock = createMockFirestore({
		onRequest: ({ path }) => {
			if (path === `${ROOT}:listCollectionIds`) {
				attempts += 1;
				if (attempts < 3) {
					return { status: 503, body: 'upstream canary body' };
				}
			}
			return null;
		}
	});

	const result = await exportSnapshot({
		projectId: PROJECT,
		databaseId: DATABASE,
		outPath: out,
		accessToken: TOKEN,
		confirmation: EXPORT_CONFIRMATION,
		endpoint: ENDPOINT,
		fetchImpl: mock.fetchImpl,
		sleep: async () => undefined
	});

	assert.equal(attempts, 3);
	assert.equal(result.totalDocuments, 0);
	const text = await readFile(out, 'utf8');
	assert.equal(text.includes('upstream canary body'), false);
});

test('surfaces HTTP status without leaking token, document ids, or field values', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const token = 'ya29.CANARY_ACCESS_TOKEN_DO_NOT_LEAK_999';
	const tokenPath = await writeTokenFile(directory, token);
	const documentId = 'private.student@example.test';
	const fieldValue = 'CANARY_FIELD_VALUE_DO_NOT_LEAK';
	const mock = createMockFirestore({
		onRequest: () => ({
			status: 403,
			body: `denied token=${token} document=${documentId} value=${fieldValue}`
		})
	});

	const captured = await captureConsole(() =>
		main(
			[
				'--project',
				PROJECT,
				'--database',
				DATABASE,
				'--access-token-file',
				tokenPath,
				'--confirm-freeze',
				EXPORT_CONFIRMATION,
				'--out',
				out
			],
			{ fetchImpl: mock.fetchImpl }
		)
	);

	assert.equal(captured.code, 1);
	assert.match(captured.stderr, /HTTP 403/);
	for (const canary of [token, documentId, fieldValue, 'denied token=']) {
		assert.equal(captured.stderr.includes(canary), false, `stderr leaked ${canary}`);
		assert.equal(captured.stdout.includes(canary), false, `stdout leaked ${canary}`);
	}
	await assert.rejects(stat(out), { code: 'ENOENT' });
});

test('access token files must be owner-only, regular, non-symlink, and not .env', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));

	const loose = join(directory, 'loose-token');
	await writeFile(loose, TOKEN, { mode: 0o644 });
	await chmod(loose, 0o644);
	await assert.rejects(readAccessTokenFile(loose), { code: 'access-token-file-permissions' });

	const restrictive = await writeTokenFile(directory);
	assert.equal(await readAccessTokenFile(restrictive), TOKEN);

	const envPath = join(directory, '.env');
	await writeFile(envPath, TOKEN, { mode: 0o600 });
	await chmod(envPath, 0o600);
	await assert.rejects(readAccessTokenFile(envPath), { code: 'access-token-file-invalid' });

	const link = join(directory, 'token-link');
	await symlink(restrictive, link);
	await assert.rejects(readAccessTokenFile(link), { code: 'access-token-file-invalid' });

	const multiline = join(directory, 'multiline-token');
	await writeFile(multiline, `${TOKEN}\nsecond-line-secret\n`, { mode: 0o600 });
	await chmod(multiline, 0o600);
	await assert.rejects(readAccessTokenFile(multiline), { code: 'access-token-file-invalid' });
});

test('CLI help and usage guards are explicit and do not make requests', async () => {
	const help = await captureConsole(() => main(['--help']));
	assert.equal(help.code, 0);
	assert.match(help.stdout, new RegExp(EXPORT_CONFIRMATION));
	assert.match(help.stdout, /roles\/datastore\.viewer/);
	assert.match(help.stdout, /owner-only-file/);

	const usage = await captureConsole(() => main(['--project', PROJECT]));
	assert.equal(usage.code, 2);
	assert.match(usage.stderr, /required/);

	assert.throws(() => parseExportArgs(['--project', PROJECT, '--endpoint', 'https://evil.test']), {
		code: 'usage'
	});
});

test('export client only accepts a plain Firestore endpoint path', () => {
	assert.throws(
		() =>
			createFirestoreReadClient({
				projectId: PROJECT,
				databaseId: DATABASE,
				accessToken: TOKEN,
				endpoint: 'https://user:pass@example.test/v1'
			}),
		{ code: 'transport-invalid' }
	);
	assert.throws(
		() =>
			createFirestoreReadClient({
				projectId: PROJECT,
				databaseId: DATABASE,
				accessToken: TOKEN,
				endpoint: 'https://example.test/v1?token=leak'
			}),
		{ code: 'transport-invalid' }
	);
});

test('summary is redacted and reports only aggregate counts', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const mock = createMockFirestore({
		documentPages: {
			accounts: [{ documents: [restDoc('accounts', 'acc_private_1', accountFields())] }]
		}
	});
	const result = await exportSnapshot({
		projectId: PROJECT,
		databaseId: DATABASE,
		outPath: out,
		accessToken: TOKEN,
		confirmation: EXPORT_CONFIRMATION,
		endpoint: ENDPOINT,
		fetchImpl: mock.fetchImpl,
		now: () => new Date('2026-11-16T00:00:00.000Z')
	});

	const summary = formatExportSummary(result);
	assert.match(summary, /accounts=1/);
	assert.equal(summary.includes(TOKEN), false);
	assert.equal(summary.includes('acc_private_1'), false);
	assert.equal(summary.includes('guru_uji'), false);
	assert.equal(summary.includes('$argon2'), false);
});

test('the synthetic migration fixture remains the authority for tooling compatibility', async () => {
	// Guards against accidental coupling to a private snapshot shape.
	const fixture = JSON.parse(await readFile(FIXTURE_PATH, 'utf8'));
	assert.equal(fixture.formatVersion, 1);
	assert.ok(fixture.collections.accounts.length > 0);
});

const FIXED_NOW = new Date('2026-11-16T00:00:00.000Z');
const REHEARSAL_READ_TIME = '2026-11-15T23:30:00.123456Z';

test('rehearsal pins every listing, page, and subcollection audit to one readTime', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const mock = createMockFirestore({
		rootPages: [
			{ collectionIds: ['accounts', 'exams'], nextPageToken: 'root-page-2' },
			{ token: 'root-page-2', collectionIds: ['attempts', 'logs', 'settings'] }
		],
		documentPages: {
			accounts: [
				{ documents: [restDoc('accounts', 'acc_1', accountFields())], nextPageToken: 'accounts-page-2' },
				{ token: 'accounts-page-2', documents: [restDoc('accounts', 'acc_2', accountFields())] }
			],
			exams: [{ documents: [restDoc('exams', 'exam_1', examFields())] }],
			attempts: [{ documents: [restDoc('attempts', 'attempt_1', attemptFields())] }],
			logs: [{ documents: [restDoc('logs', 'log_1', logFields())] }],
			settings: [{ documents: [restDoc('settings', 'portal', settingsFields())] }]
		}
	});

	const result = await exportSnapshot({
		projectId: PROJECT,
		databaseId: DATABASE,
		outPath: out,
		accessToken: TOKEN,
		rehearsal: true,
		readTime: REHEARSAL_READ_TIME,
		endpoint: ENDPOINT,
		fetchImpl: mock.fetchImpl,
		now: () => FIXED_NOW
	});

	assert.equal(result.snapshotMode, 'rehearsal-point-in-time');
	assert.equal(result.readTime, REHEARSAL_READ_TIME);
	assert.equal(result.totalDocuments, 6);
	assert.equal(mock.calls.length, 2 + 6 + 6);

	for (const call of mock.calls) {
		if (call.path.endsWith(':listCollectionIds')) {
			assert.equal(call.body.readTime, REHEARSAL_READ_TIME, `missing readTime on ${call.path}`);
		} else {
			assert.equal(call.query.readTime, REHEARSAL_READ_TIME, `missing readTime on ${call.path}`);
		}
	}

	// The same value is used on a second page of both listing kinds.
	const rootCalls = mock.calls.filter(
		(call) => call.path.endsWith(':listCollectionIds') && call.path === `${ROOT}:listCollectionIds`
	);
	const accountsCalls = mock.calls.filter(
		(call) => call.method === 'GET' && call.path === `${ROOT}/accounts`
	);
	assert.equal(rootCalls[1].body.pageToken, 'root-page-2');
	assert.equal(rootCalls[1].body.readTime, REHEARSAL_READ_TIME);
	assert.equal(accountsCalls[1].query.pageToken, 'accounts-page-2');
	assert.equal(accountsCalls[1].query.readTime, REHEARSAL_READ_TIME);

	const snapshot = JSON.parse(await readFile(out, 'utf8'));
	assert.equal(snapshot.metadata.snapshotMode, 'rehearsal-point-in-time');
	assert.equal(snapshot.metadata.writeFreezeConfirmed, false);
	assert.equal(snapshot.metadata.consistency, 'point-in-time-readTime');
	assert.equal(snapshot.metadata.readTime, REHEARSAL_READ_TIME);
	assert.equal(snapshot.metadata.readTimeAgeMs, 1_799_876);
	assert.equal(snapshot.metadata.startedAt, FIXED_NOW.toISOString());
	assert.equal(snapshot.metadata.completedAt, FIXED_NOW.toISOString());

	const loaded = await loadSnapshot(out);
	assert.deepEqual(loaded.documents.accounts.map((document) => document.id), ['acc_1', 'acc_2']);
});

test('readTime validation is strict, canonical, and fails before any request', () => {
	assert.deepEqual(normaliseRehearsalReadTime('2026-11-15T23:15:00Z', FIXED_NOW), {
		value: '2026-11-15T23:15:00.000000Z',
		ageMs: REHEARSAL_READ_TIME_MAX_AGE_MS
	});
	assert.deepEqual(normaliseRehearsalReadTime('2026-11-15T23:30:00.123Z', FIXED_NOW), {
		value: '2026-11-15T23:30:00.123000Z',
		ageMs: 1_799_877
	});

	const invalid = [
		'',
		'2026-11-15T23:30:00.1234567Z',
		'2026-11-15T23:30:00.123456',
		'2026-11-15T23:30:00.123456+00:00',
		'2026-11-15 23:30:00Z',
		'2026-02-31T00:00:00Z',
		' 2026-11-15T23:30:00Z',
		'2026-11-15T23:30:00Z '
	];
	for (const value of invalid) {
		assert.throws(() => normaliseRehearsalReadTime(value, FIXED_NOW), {
			code: 'read-time-invalid'
		});
	}
	assert.throws(
		() => normaliseRehearsalReadTime('2026-11-15T23:14:59.999Z', FIXED_NOW),
		{ code: 'read-time-expired' }
	);
	assert.throws(
		() => normaliseRehearsalReadTime('2026-11-16T00:00:00.000001Z', FIXED_NOW),
		{ code: 'read-time-future' }
	);
});

test('rehearsal mode requires readTime and cannot weaken the freeze mode', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const mock = createMockFirestore();
	const base = {
		projectId: PROJECT,
		databaseId: DATABASE,
		outPath: out,
		accessToken: TOKEN,
		endpoint: ENDPOINT,
		fetchImpl: mock.fetchImpl,
		now: () => FIXED_NOW
	};

	await assert.rejects(exportSnapshot({ ...base, rehearsal: true }), {
		code: 'read-time-required'
	});
	await assert.rejects(
		exportSnapshot({
			...base,
			rehearsal: true,
			readTime: REHEARSAL_READ_TIME,
			confirmation: EXPORT_CONFIRMATION
		}),
		{ code: 'rehearsal-confirmation-conflict' }
	);
	await assert.rejects(exportSnapshot({ ...base, readTime: REHEARSAL_READ_TIME }), {
		code: 'read-time-not-allowed'
	});
	await assert.rejects(
		exportSnapshot({ ...base, rehearsal: true, readTime: '2026-11-15T22:00:00Z' }),
		{ code: 'read-time-expired' }
	);
	await assert.rejects(
		exportSnapshot({ ...base, rehearsal: true, readTime: '2026-11-16T01:00:00Z' }),
		{ code: 'read-time-future' }
	);
	assert.equal(mock.calls.length, 0, 'invalid modes must fail before any network request');
	await assert.rejects(stat(out), { code: 'ENOENT' });
});

test('rehearsal keeps readTime on retries and does not leak secrets', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const out = join(directory, 'snapshot.json');
	const token = 'ya29.REHEARSAL_CANARY_TOKEN_DO_NOT_LEAK_999';
	const tokenPath = await writeTokenFile(directory, token);
	let attempts = 0;
	const mock = createMockFirestore({
		onRequest: ({ path }) => {
			if (path === `${ROOT}:listCollectionIds`) {
				attempts += 1;
				if (attempts < 2) {
					return { status: 503, body: `retry token=${token}` };
				}
			}
			return null;
		}
	});

	const captured = await captureConsole(() =>
		main(
			[
				'--project',
				PROJECT,
				'--database',
				DATABASE,
				'--access-token-file',
				tokenPath,
				'--rehearsal',
				'--read-time',
				REHEARSAL_READ_TIME,
				'--json',
				'--out',
				out
			],
			{ fetchImpl: mock.fetchImpl, now: () => FIXED_NOW }
		)
	);

	assert.equal(captured.code, 0, captured.stderr);
	assert.equal(attempts, 2);
	const rootCalls = mock.calls.filter((call) => call.path === `${ROOT}:listCollectionIds`);
	const documentCalls = mock.calls.filter((call) => call.method === 'GET');
	assert.equal(rootCalls.length, 2);
	assert.equal(documentCalls.length, 5);
	assert.ok(rootCalls.every((call) => call.body.readTime === REHEARSAL_READ_TIME));
	assert.ok(documentCalls.every((call) => call.query.readTime === REHEARSAL_READ_TIME));
	const report = JSON.parse(captured.stdout);
	assert.equal(report.snapshotMode, 'rehearsal-point-in-time');
	assert.equal(report.readTime, REHEARSAL_READ_TIME);
	for (const canary of [token, 'retry token=', 'REHEARSAL_CANARY']) {
		assert.equal(captured.stdout.includes(canary), false);
		assert.equal(captured.stderr.includes(canary), false);
	}
	const text = await readFile(out, 'utf8');
	assert.equal(text.includes(token), false);
});

test('CLI rejects rehearsal without readTime or with a freeze confirmation', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-export-'));
	const tokenPath = await writeTokenFile(directory);
	const base = [
		'--project',
		PROJECT,
		'--database',
		DATABASE,
		'--access-token-file',
		tokenPath,
		'--out',
		join(directory, 'snapshot.json')
	];

	const missing = await captureConsole(() => main([...base, '--rehearsal']));
	assert.equal(missing.code, 2);
	assert.match(missing.stderr, /requires --read-time/);

	const conflict = await captureConsole(() =>
		main([
			...base,
			'--rehearsal',
			'--read-time',
			REHEARSAL_READ_TIME,
			'--confirm-freeze',
			EXPORT_CONFIRMATION
		])
	);
	assert.equal(conflict.code, 2);
	assert.match(conflict.stderr, /must not be combined/);

	const parsed = parseExportArgs(['--rehearsal', '--read-time', REHEARSAL_READ_TIME]);
	assert.equal(parsed.rehearsal, true);
	assert.equal(parsed.readTime, REHEARSAL_READ_TIME);
});
