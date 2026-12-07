import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { chmod, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import test from 'node:test';

import { TARGET_MIGRATIONS } from '../../../scripts/migrate-firestore/lib/constants.mjs';
import { transformSnapshot } from '../../../scripts/migrate-firestore/lib/transform.mjs';
import {
	REMOTE_APPLY_CONFIRMATION,
	canonicalizeSql,
	parseRemoteApplyArgs,
	readTokenFile,
	resolveRemoteTarget,
	runRemoteImport
} from '../../../scripts/migrate-firestore/remote-apply.mjs';
import {
	FIXTURE_PATH,
	VALID_HASH,
	account,
	readFixtureSnapshot,
	snapshotFromObject
} from './helpers.mjs';

const exec = promisify(execFile);
const MIGRATIONS = fileURLToPath(new URL('../../../backend/migrations', import.meta.url));
const CLI = fileURLToPath(new URL('../../../scripts/migrate-firestore/remote-apply.mjs', import.meta.url));
const TOKEN = 'test-token-0123456789';
const PII = [
	VALID_HASH,
	'Siswa Sintetis A',
	'Siswa Sintetis B',
	'0000000001',
	'https://docs.google.com/forms/d/e/SYNTHETIC/viewform',
	'https://script.google.com/macros/s/SYNTHETIC/exec'
];

/**
 * Synthetic Hrana v2 server backed by an in-memory SQLite database. It never
 * contacts a network beyond the loopback listener used by the test process.
 * @param {{
 *   setup?: (database: DatabaseSync) => void | Promise<void>,
 *   failOnInsert?: {table: string, ordinal: number},
 *   destroyAfterCommit?: boolean,
 *   hostedSchema?: boolean,
 *   mutateSchemaSql?: (row: {type: string, name: string, tbl_name: string, sql: string}) => string
 * }} [options]
 */
async function startMockHrana(options = {}) {
	const database = new DatabaseSync(':memory:');
	for (const name of TARGET_MIGRATIONS) {
		const sql = await readFile(join(MIGRATIONS, name), 'utf8');
		database.exec(sql);
		database
			.prepare('INSERT INTO schema_migrations (version, checksum) VALUES (?, ?)')
			.run(
				name.replace(/\.sql$/i, ''),
				createHash('sha256').update(sql).digest('hex')
			);
	}
	if (options.setup) await options.setup(database);

	/** @type {Map<string, any>} */
	const streams = new Map();
	/** @type {{sql: string, args: unknown[]}[]} */
	const requests = [];
	/** @type {(string | undefined)[]} */
	const authHeaders = [];
	let nextId = 0;

	const server = createServer((request, response) => {
		void handle(request, response).catch(() => {
			response.statusCode = 500;
			response.end('{}');
		});
	});

	async function handle(request, response) {
		if (request.method !== 'POST' || request.url !== '/v2/pipeline') {
			response.statusCode = 404;
			response.end('{}');
			return;
		}
		authHeaders.push(request.headers.authorization);
		if (request.headers.authorization !== `Bearer ${TOKEN}`) {
			response.statusCode = 401;
			response.end('{}');
			return;
		}
		let raw = '';
		for await (const chunk of request) raw += chunk;
		const payload = JSON.parse(raw);
		let stream;
		if (!payload.baton) {
			const id = `baton-${++nextId}`;
			stream = { id, inTransaction: false, closed: false, inserts: new Map() };
			streams.set(id, stream);
		} else {
			stream = streams.get(payload.baton);
		}
		if (!stream || stream.closed) {
			response.statusCode = 400;
			response.end('{}');
			return;
		}

		const results = [];
		for (const item of payload.requests) {
			if (item.type === 'close') {
				if (stream.inTransaction) {
					database.exec('ROLLBACK');
					stream.inTransaction = false;
				}
				stream.closed = true;
				streams.delete(stream.id);
				results.push({ type: 'ok', response: { type: 'close' } });
				continue;
			}
			if (item.type !== 'execute') {
				results.push({ type: 'error', error: { code: 'UNSUPPORTED' } });
				continue;
			}

			const sql = String(item.stmt?.sql ?? '');
			const args = (item.stmt?.args ?? []).map(decodeArg);
			requests.push({ sql, args });

			const insert = /^INSERT INTO ([A-Za-z_][A-Za-z0-9_]*)/.exec(sql);
			if (insert) {
				const table = insert[1];
				const count = (stream.inserts.get(table) ?? 0) + 1;
				stream.inserts.set(table, count);
				if (options.failOnInsert?.table === table && options.failOnInsert.ordinal === count) {
					results.push({
						type: 'error',
						error: { code: 'SQLITE_CONSTRAINT', message: 'synthetic insert failure' }
					});
					continue;
				}
			}

			try {
				if (sql === 'BEGIN IMMEDIATE') {
					database.exec(sql);
					stream.inTransaction = true;
					results.push(okExecute([]));
					continue;
				}
				if (sql === 'ROLLBACK') {
					database.exec(sql);
					stream.inTransaction = false;
					results.push(okExecute([]));
					continue;
				}
				if (sql === 'COMMIT') {
					database.exec(sql);
					stream.inTransaction = false;
					if (options.destroyAfterCommit) {
						response.socket.destroy();
						return;
					}
					results.push(okExecute([]));
					continue;
				}

				if (
					options.hostedSchema &&
					/^SELECT type, name, tbl_name, sql FROM sqlite_master/.test(sql)
				) {
					const rows = database.prepare(sql).all();
					const columns = [
						{ name: 'type', decltype: 'text' },
						{ name: 'name', decltype: 'text' },
						{ name: 'tbl_name', decltype: 'text' },
						{ name: 'sql', decltype: 'text' }
					];
					const rewritten = rows.map((row) => {
						let value = row.sql;
						if (options.mutateSchemaSql && value !== null) {
							value = options.mutateSchemaSql({ ...row, sql: value });
						}
						return {
							type: row.type,
							name: row.name,
							tbl_name: row.tbl_name,
							sql: value === null ? null : hostedNormalizeSql(value)
						};
					});
					results.push(rowResult(columns, rewritten));
					continue;
				}

				if (options.hostedSchema && /^PRAGMA table_info\b/.test(sql)) {
					const statement = database.prepare(sql);
					const rows = statement.all();
					const columns = (statement.columns?.() ?? []).map((column) => ({
						name: column.name,
						decltype: column.type ?? null
					}));
					const rewritten = rows.map((row) => ({
						...row,
						dflt_value:
							row.dflt_value === null || row.dflt_value === undefined
								? row.dflt_value
								: `(${hostedNormalizeSql(row.dflt_value)})`
					}));
					results.push(rowResult(columns, rewritten));
					continue;
				}

				const statement = database.prepare(sql);
				if (item.stmt?.want_rows) {
					const rows = statement.all(...args);
					const columns = (statement.columns?.() ?? []).map((column) => ({
						name: column.name,
						decltype: column.type ?? null
					}));
					results.push({
						type: 'ok',
						response: {
							type: 'execute',
							result: {
								cols: columns,
								rows: rows.map((row) => columns.map((column) => encodeValue(row[column.name]))),
								affected_row_count: 0,
								last_insert_rowid: null
							}
						}
					});
				} else {
					const info = statement.run(...args);
					results.push(okExecute([], Number(info.changes)));
				}
			} catch (error) {
				results.push({
					type: 'error',
					error: { code: 'SQLITE_ERROR', message: String(error?.message ?? 'synthetic error') }
				});
			}
		}

		response.setHeader('content-type', 'application/json');
		response.end(
			JSON.stringify({
				baton: stream.closed ? null : stream.id,
				base_url: null,
				results
			})
		);
	}

	await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
	const address = server.address();
	const url = `http://127.0.0.1:${address.port}`;
	return {
		url,
		database,
		requests,
		authHeaders,
		async close() {
			await new Promise((resolve) => server.close(resolve));
			database.close();
		}
	};
}

/** @param {unknown[]} [rows] @param {number} [changes] */
function okExecute(rows, changes = 0) {
	return {
		type: 'ok',
		response: {
			type: 'execute',
			result: {
				cols: [],
				rows,
				affected_row_count: changes,
				last_insert_rowid: null
			}
		}
	};
}

/**
 * @param {{name: string, decltype: string | null}[]} columns
 * @param {Record<string, unknown>[]} rows
 */
function rowResult(columns, rows) {
	return {
		type: 'ok',
		response: {
			type: 'execute',
			result: {
				cols: columns,
				rows: rows.map((row) => columns.map((column) => encodeValue(row[column.name]))),
				affected_row_count: 0,
				last_insert_rowid: null
			}
		}
	};
}

/**
 * Simulate the hosted schema rewriter reported by the coordinator: comments are
 * stripped, bare words are lowercased, whitespace is collapsed, and spaces
 * around parentheses/commas are removed. String literals keep their exact
 * content. This helper intentionally does not call the production
 * canonicalizer.
 * @param {string} sql
 */
function hostedNormalizeSql(sql) {
	/** @type {{kind: string, text: string}[]} */
	const tokens = [];
	let index = 0;
	while (index < sql.length) {
		const character = sql[index];
		if (/\s/.test(character)) {
			index += 1;
			continue;
		}
		if (character === '-' && sql[index + 1] === '-') {
			index += 2;
			while (index < sql.length && sql[index] !== '\n' && sql[index] !== '\r') index += 1;
			continue;
		}
		if (character === '/' && sql[index + 1] === '*') {
			index += 2;
			while (index < sql.length && !(sql[index] === '*' && sql[index + 1] === '/')) {
				index += 1;
			}
			if (index < sql.length) index += 2;
			continue;
		}
		if (character === "'") {
			const parsed = readTestQuoted(sql, index, "'");
			tokens.push({ kind: 'string', text: `'${parsed.value.replaceAll("'", "''")}'` });
			index = parsed.end;
			continue;
		}
		if (character === '"' || character === '`') {
			const parsed = readTestQuoted(sql, index, character);
			tokens.push({
				kind: 'quoted',
				text: `${character}${parsed.value.replaceAll(character, character + character)}${character}`
			});
			index = parsed.end;
			continue;
		}
		if (character === '[') {
			const close = sql.indexOf(']', index + 1);
			const end = close === -1 ? sql.length : close;
			tokens.push({ kind: 'quoted', text: `[${sql.slice(index + 1, end)}]` });
			index = close === -1 ? sql.length : close + 1;
			continue;
		}
		if (/[0-9]/.test(character) || (character === '.' && /[0-9]/.test(sql[index + 1]))) {
			const match = /^(?:0[xX][0-9a-fA-F]+|(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?)/.exec(
				sql.slice(index)
			);
			tokens.push({ kind: 'number', text: match[0].toLowerCase() });
			index += match[0].length;
			continue;
		}
		if (/[A-Za-z_]/.test(character)) {
			let end = index + 1;
			while (end < sql.length && /[A-Za-z0-9_$]/.test(sql[end])) end += 1;
			tokens.push({ kind: 'word', text: sql.slice(index, end).toLowerCase() });
			index = end;
			continue;
		}
		const operator = readTestOperator(sql, index);
		tokens.push({ kind: 'op', text: operator });
		index += operator.length;
	}

	while (tokens.length > 0 && tokens[tokens.length - 1].kind === 'op' && tokens[tokens.length - 1].text === ';') {
		tokens.pop();
	}

	for (const token of tokens) {
		if (token.kind === 'op' && token.text === '<>') token.text = '!=';
	}
	for (let position = 0; position + 3 < tokens.length; position += 1) {
		if (
			tokens[position].kind === 'word' &&
			tokens[position].text === 'primary' &&
			tokens[position + 1].text === 'key' &&
			tokens[position + 2].text === 'not' &&
			tokens[position + 3].text === 'null'
		) {
			tokens.splice(
				position,
				4,
				{ kind: 'word', text: 'not' },
				{ kind: 'word', text: 'null' },
				{ kind: 'word', text: 'primary' },
				{ kind: 'word', text: 'key' }
			);
			position += 3;
		}
	}

	let output = '';
	for (let position = 0; position < tokens.length; position += 1) {
		const token = tokens[position];
		if (output === '') {
			output = token.text;
		} else if (token.kind === 'op' && [')', ',', ';'].includes(token.text)) {
			output += token.text;
		} else if (tokens[position - 1].kind === 'op' && tokens[position - 1].text === '(') {
			output += token.text;
		} else {
			output += ` ${token.text}`;
		}
	}
	return output;
}

/** @param {string} sql @param {number} start @param {string} quote */
function readTestQuoted(sql, start, quote) {
	let value = '';
	let index = start + 1;
	while (index < sql.length) {
		if (sql[index] === quote) {
			if (sql[index + 1] === quote) {
				value += quote;
				index += 2;
				continue;
			}
			return { value, end: index + 1 };
		}
		value += sql[index];
		index += 1;
	}
	return { value, end: sql.length };
}

/** @param {string} sql @param {number} index */
function readTestOperator(sql, index) {
	for (const operator of ['->>', '->', '||', '<<', '>>', '<=', '>=', '==', '!=', '<>']) {
		if (sql.startsWith(operator, index)) return operator;
	}
	return sql[index];
}

/** @param {any} value */
function decodeArg(value) {
	if (!value || typeof value !== 'object') return null;
	if (value.type === 'null') return null;
	if (value.type === 'integer') return Number(value.value);
	if (value.type === 'float') return Number(value.value);
	if (value.type === 'text') return String(value.value);
	throw new Error('unsupported synthetic argument');
}

/** @param {unknown} value */
function encodeValue(value) {
	if (value === null || value === undefined) return { type: 'null' };
	if (typeof value === 'bigint') return { type: 'integer', value: String(value) };
	if (typeof value === 'number') {
		return Number.isInteger(value)
			? { type: 'integer', value: String(value) }
			: { type: 'float', value };
	}
	if (typeof value === 'string') return { type: 'text', value };
	throw new Error('unsupported synthetic value');
}

/** @template T @param {(server: Awaited<ReturnType<typeof startMockHrana>>) => Promise<T>} body */
async function withServer(options, body) {
	const server = await startMockHrana(options);
	try {
		return await body(server);
	} finally {
		await server.close();
	}
}

/** @param {Awaited<ReturnType<typeof readFixtureSnapshot>>} snapshot */
function planFor(snapshot) {
	const plan = transformSnapshot(snapshot);
	assert.deepEqual(plan.errors, []);
	return plan;
}

/**
 * @param {Awaited<ReturnType<typeof startMockHrana>>} server
 * @param {ReturnType<typeof transformSnapshot>} plan
 * @param {Awaited<ReturnType<typeof readFixtureSnapshot>>} snapshot
 * @param {Record<string, unknown>} [overrides]
 */
function runImport(server, plan, snapshot, overrides = {}) {
	return runRemoteImport({
		plan,
		sourceSha256: snapshot.sha256,
		target: server.url,
		token: TOKEN,
		apply: false,
		migrationsDir: MIGRATIONS,
		allowLoopbackTestEndpoint: true,
		importedAt: '2026-11-16T00:00:00.000Z',
		...overrides
	});
}

/** @param {DatabaseSync} database @param {string} table */
function count(database, table) {
	return Number(database.prepare(`SELECT count(*) AS count FROM ${table}`).get().count);
}

test('dry run is the default, verifies the target, and writes nothing', async () => {
	await withServer({}, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		const report = await runImport(server, plan, snapshot);

		assert.equal(report.mode, 'dry-run');
		assert.equal(report.apply.committed, false);
		assert.equal(report.idempotency.status, 'fresh');
		assert.deepEqual(report.counts.verified, {
			accounts: 0,
			exams: 0,
			attempts: 0,
			logs: 0,
			settings: 0
		});
		for (const table of ['accounts', 'exams', 'attempts', 'logs', 'settings']) {
			assert.equal(count(server.database, table), 0, table);
		}
		assert.equal(
			Number(
				server.database
					.prepare("SELECT count(*) AS count FROM sqlite_master WHERE name = 'examshield_import_ledger'")
					.get().count
			),
			0
		);
		assert.ok(server.requests.some((request) => request.sql === 'BEGIN IMMEDIATE'));
		assert.ok(server.requests.some((request) => request.sql === 'ROLLBACK'));
		assert.equal(
			server.requests.some((request) => request.sql.startsWith('INSERT')),
			false
		);
		assert.equal(server.authHeaders.every((value) => value === `Bearer ${TOKEN}`), true);
	});
});

test('apply inserts every row inside one transaction and verifies counts and digests', async () => {
	await withServer({}, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		const report = await runImport(server, plan, snapshot, {
			apply: true,
			confirmation: REMOTE_APPLY_CONFIRMATION
		});

		assert.equal(report.mode, 'apply');
		assert.equal(report.apply.committed, true);
		assert.equal(report.apply.integrity, 'ok');
		assert.equal(report.idempotency.status, 'fresh');
		assert.deepEqual(report.counts.planned, {
			accounts: 3,
			exams: 2,
			attempts: 2,
			logs: 2,
			settings: 1
		});
		assert.deepEqual(report.counts.verified, report.counts.required);

		assert.equal(count(server.database, 'accounts'), 3);
		assert.equal(count(server.database, 'exams'), 2);
		assert.equal(count(server.database, 'attempts'), 2);
		assert.equal(count(server.database, 'logs'), 2);
		assert.equal(count(server.database, 'settings'), 1);

		const revisions = server.database
			.prepare('SELECT revision FROM attempts ORDER BY revision')
			.all()
			.map((row) => Number(row.revision));
		assert.deepEqual(revisions, [1, 2]);
		assert.equal(
			Number(server.database.prepare('SELECT revision FROM monitoring_revision WHERE id = 1').get().revision),
			2
		);

		const ledger = server.database.prepare('SELECT * FROM examshield_import_ledger').all();
		assert.equal(ledger.length, 1);
		assert.equal(ledger[0].source_sha256, snapshot.sha256);
		assert.equal(ledger[0].data_sha256, report.source.dataSha256);
		assert.equal(ledger[0].row_digest, report.source.rowDigest);
		assert.equal(ledger[0].imported_at, '2026-11-16T00:00:00.000Z');

		const begins = server.requests.filter((request) => request.sql === 'BEGIN IMMEDIATE');
		const commits = server.requests.filter((request) => request.sql === 'COMMIT');
		assert.equal(begins.length, 1);
		assert.equal(commits.length, 1);
	});
});

test('insert values are bound parameters and never appear in SQL text', async () => {
	await withServer({}, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		await runImport(server, plan, snapshot, {
			apply: true,
			confirmation: REMOTE_APPLY_CONFIRMATION
		});

		const inserts = server.requests.filter((request) => request.sql.startsWith('INSERT INTO '));
		assert.ok(inserts.length >= 10);
		for (const request of inserts) {
			assert.match(
				request.sql,
				/^INSERT INTO [A-Za-z_][A-Za-z0-9_]* \([A-Za-z_][A-Za-z0-9_]*(, [A-Za-z_][A-Za-z0-9_]*)*\) VALUES \((\?(, \?)*)\)$/
			);
			for (const secret of PII) {
				assert.equal(request.sql.includes(secret), false);
			}
			assert.ok(request.args.length > 0);
		}

		const boundNames = inserts
			.flatMap((request) => request.args)
			.filter((value) => value === 'Siswa Sintetis A');
		assert.ok(boundNames.length >= 1, 'student name is bound as a parameter');
		const logInserts = inserts.filter((request) => request.sql.startsWith('INSERT INTO logs'));
		assert.ok(
			logInserts.some((request) => request.args.includes('Memuat ulang halaman ujian')),
			'log reason is bound as a parameter'
		);
	});
});

test('a target with any application row is refused, including a synthetic bootstrap account', async () => {
	await withServer(
		{
			setup(database) {
				database
					.prepare(
						`INSERT INTO accounts
						 (id, username, password_hash, role, active, session_version, created_at, updated_at)
						 VALUES (?, ?, ?, ?, ?, ?, ?, ?)`
					)
					.run(
						'acc_bootstrap',
						'bootstrap',
						VALID_HASH,
						'superadmin',
						1,
						0,
						'2026-11-16T00:00:00.000Z',
						'2026-11-16T00:00:00.000Z'
					);
			}
		},
		async (server) => {
			const snapshot = await readFixtureSnapshot();
			const plan = planFor(snapshot);
			await assert.rejects(
				runImport(server, plan, snapshot),
				(error) =>
					error.code === 'remote-target-blocked' &&
					error.details.issues.includes('target-not-empty')
			);
			assert.equal(count(server.database, 'accounts'), 1);
			assert.equal(server.requests.some((request) => request.sql.startsWith('INSERT')), false);
			assert.equal(
				Number(
					server.database
						.prepare("SELECT count(*) AS count FROM sqlite_master WHERE name = 'examshield_import_ledger'")
						.get().count
				),
				0
			);
		}
	);
});

test('a non-empty rate-limit table and a dirty monitoring counter fail closed', async () => {
	await withServer(
		{
			setup(database) {
				database
					.prepare(
						'INSERT INTO rate_limit_buckets (bucket_hash, window_start_ms, window_end_ms, hits, updated_at_ms) VALUES (?, ?, ?, ?, ?)'
					)
					.run('a'.repeat(64), 0, 1, 1, 0);
			}
		},
		async (server) => {
			const snapshot = await readFixtureSnapshot();
			const plan = planFor(snapshot);
			await assert.rejects(
				runImport(server, plan, snapshot),
				(error) =>
					error.code === 'remote-target-blocked' &&
					error.details.issues.includes('target-rate-limit-not-empty')
			);
		}
	);

	await withServer(
		{
			setup(database) {
				database.prepare('UPDATE monitoring_revision SET revision = 5 WHERE id = 1').run();
			}
		},
		async (server) => {
			const snapshot = await readFixtureSnapshot();
			const plan = planFor(snapshot);
			await assert.rejects(
				runImport(server, plan, snapshot),
				(error) =>
					error.code === 'remote-target-blocked' &&
					error.details.issues.includes('target-revision-not-clean')
			);
		}
	);
});

test('unexpected, missing, or altered schema objects fail closed', async () => {
	await withServer(
		{
			setup(database) {
				database.exec('CREATE TABLE unexpected_data (id TEXT)');
			}
		},
		async (server) => {
			const snapshot = await readFixtureSnapshot();
			await assert.rejects(
				runImport(server, planFor(snapshot), snapshot),
				(error) =>
					error.code === 'remote-target-blocked' &&
					error.details.issues.includes('target-schema-unexpected')
			);
		}
	);

	await withServer(
		{
			setup(database) {
				database.exec('DROP TABLE logs');
			}
		},
		async (server) => {
			const snapshot = await readFixtureSnapshot();
			await assert.rejects(
				runImport(server, planFor(snapshot), snapshot),
				(error) =>
					error.code === 'remote-target-blocked' &&
					error.details.issues.includes('target-schema-missing')
			);
		}
	);

	await withServer(
		{
			setup(database) {
				database.exec('ALTER TABLE accounts ADD COLUMN unreviewed TEXT');
			}
		},
		async (server) => {
			const snapshot = await readFixtureSnapshot();
			await assert.rejects(
				runImport(server, planFor(snapshot), snapshot),
				(error) =>
					error.code === 'remote-target-blocked' &&
					error.details.issues.includes('target-schema-mismatch')
			);
		}
	);
});

test('SQL canonicalization ignores comments and formatting but preserves semantics', () => {
	const local = `-- leading comment
CREATE TABLE t (
    id TEXT PRIMARY KEY, -- inline comment
    note TEXT DEFAULT 'a--b /* not a comment */',
    "timestamp" TEXT
);`;
	const hosted = `create table t(id text primary key,note text default 'a--b /* not a comment */',timestamp text)`;

	assert.equal(canonicalizeSql(local), canonicalizeSql(hosted));
	assert.notEqual(
		canonicalizeSql(local),
		canonicalizeSql(local.replace("'a--b /* not a comment */'", "'a--c /* not a comment */'"))
	);
	assert.notEqual(
		canonicalizeSql('CHECK (x IN (0, 1))'),
		canonicalizeSql('CHECK (x IN (0, 2))')
	);
	assert.notEqual(canonicalizeSql('BEFORE UPDATE'), canonicalizeSql('AFTER UPDATE'));
	assert.notEqual(
		canonicalizeSql('CREATE TABLE t (id TEXT)'),
		canonicalizeSql('CREATE TABLE u (id TEXT)')
	);
	assert.notEqual(
		canonicalizeSql('id TEXT PRIMARY KEY NOT NULL'),
		canonicalizeSql('id TEXT PRIMARY KEY')
	);

	// Reviewed equivalences used by hosted SQLite.
	assert.equal(canonicalizeSql('a <> b'), canonicalizeSql('a != b'));
	assert.equal(
		canonicalizeSql('id TEXT PRIMARY KEY NOT NULL'),
		canonicalizeSql('id TEXT NOT NULL PRIMARY KEY')
	);

	// The equivalences are narrow and must not hide other changes.
	assert.notEqual(canonicalizeSql('a <> b'), canonicalizeSql('a = b'));
	assert.notEqual(canonicalizeSql('a <> b'), canonicalizeSql('a <= b'));
	assert.notEqual(
		canonicalizeSql('id TEXT PRIMARY KEY NOT NULL'),
		canonicalizeSql('id TEXT PRIMARY KEY')
	);
	assert.notEqual(canonicalizeSql('(a) + (b)'), canonicalizeSql('a + b'));
});

test('hosted-normalized schema (comments stripped, case and punctuation changed) passes', async () => {
	await withServer({ hostedSchema: true }, async (server) => {
		const local = server.database
			.prepare("SELECT sql FROM sqlite_master WHERE name = 'accounts'")
			.get().sql;
		assert.notEqual(hostedNormalizeSql(local), local, 'the fixture must exercise reformatting');

		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		const report = await runImport(server, plan, snapshot, {
			apply: true,
			confirmation: REMOTE_APPLY_CONFIRMATION
		});
		assert.equal(report.apply.committed, true);
		assert.equal(report.idempotency.status, 'fresh');
		assert.equal(count(server.database, 'accounts'), 3);
	});
});

test('semantic schema changes fail closed despite hosted normalization', async () => {
	const cases = [
		{
			name: 'accounts',
			from: 'CHECK (active IN (0, 1))',
			to: 'CHECK (active IN (0, 2))'
		},
		{
			name: 'accounts',
			from: 'NOT NULL CHECK (length(trim(id)) > 0)',
			to: 'CHECK (length(trim(id)) > 0)'
		},
		{
			name: 'logs_reject_update',
			from: "'logs are append-only'",
			to: "'logs are editable'"
		},
		{
			name: 'attempts_reject_revision_edit',
			from: 'BEFORE UPDATE OF revision',
			to: 'AFTER UPDATE OF revision'
		},
		{
			name: 'accounts',
			from: "DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
			to: "DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now2'))"
		}
	];

	for (const mutation of cases) {
		await withServer(
			{
				hostedSchema: true,
				mutateSchemaSql(row) {
					if (row.name !== mutation.name) return row.sql;
					assert.ok(
						row.sql.includes(mutation.from),
						`mutation target must exist in ${mutation.name}`
					);
					return row.sql.replace(mutation.from, mutation.to);
				}
			},
			async (server) => {
				const snapshot = await readFixtureSnapshot();
				await assert.rejects(
					runImport(server, planFor(snapshot), snapshot),
					(error) =>
						error.code === 'remote-target-blocked' &&
						error.details.issues.includes('target-schema-mismatch')
				);
			}
		);
	}
});

test('a migration ledger checksum mismatch is refused', async () => {
	await withServer(
		{
			setup(database) {
				database
					.prepare('UPDATE schema_migrations SET checksum = ? WHERE version = ?')
					.run('0'.repeat(64), '0001_initial');
			}
		},
		async (server) => {
			const snapshot = await readFixtureSnapshot();
			await assert.rejects(
				runImport(server, planFor(snapshot), snapshot),
				(error) =>
					error.code === 'remote-target-blocked' &&
					error.details.issues.includes('target-ledger-mismatch')
			);
		}
	);
});

test('a rerun of the same import is a verified no-op', async () => {
	await withServer({}, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		await runImport(server, plan, snapshot, {
			apply: true,
			confirmation: REMOTE_APPLY_CONFIRMATION
		});
		const before = server.requests.length;
		const second = await runImport(server, plan, snapshot, {
			apply: true,
			confirmation: REMOTE_APPLY_CONFIRMATION
		});

		assert.equal(second.idempotency.status, 'already-applied');
		assert.equal(second.apply.committed, false);
		assert.deepEqual(second.counts.verified, {
			accounts: 3,
			exams: 2,
			attempts: 2,
			logs: 2,
			settings: 1
		});
		const after = server.requests.slice(before);
		assert.equal(
			after.some((request) => request.sql.startsWith('INSERT')),
			false,
			'the no-op must not insert duplicate rows'
		);
		assert.equal(count(server.database, 'accounts'), 3);
		assert.equal(count(server.database, 'logs'), 2);
	});
});

test('a mid-import failure rolls back every row and never logs values', async () => {
	await withServer({ failOnInsert: { table: 'logs', ordinal: 2 } }, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		let captured;
		await assert.rejects(
			runImport(server, plan, snapshot, {
				apply: true,
				confirmation: REMOTE_APPLY_CONFIRMATION
			}),
			(error) => {
				captured = error;
				return error.code === 'remote-statement-failed';
			}
		);

		for (const table of ['accounts', 'exams', 'attempts', 'logs', 'settings']) {
			assert.equal(count(server.database, table), 0, `${table} must roll back`);
		}
		assert.equal(
			Number(
				server.database
					.prepare("SELECT count(*) AS count FROM sqlite_master WHERE name = 'examshield_import_ledger'")
					.get().count
			),
			0
		);
		assert.equal(
			Number(server.database.prepare('SELECT revision FROM monitoring_revision WHERE id = 1').get().revision),
			0
		);

		const text = `${captured.message} ${JSON.stringify(captured.details ?? {})}`;
		for (const secret of [...PII, TOKEN]) {
			assert.equal(text.includes(secret), false);
		}
		assert.equal(captured.details.rollback, 'confirmed');
	});
});

test('an uncertain commit is detected on rerun through the import ledger', async () => {
	await withServer({ destroyAfterCommit: true }, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		await assert.rejects(
			runImport(server, plan, snapshot, {
				apply: true,
				confirmation: REMOTE_APPLY_CONFIRMATION
			}),
			(error) => error.code === 'remote-commit-uncertain'
		);

		// The server committed before dropping the response. A rerun must verify
		// the exact import through the ledger and must not write again.
		assert.equal(count(server.database, 'accounts'), 3);
		const second = await runImport(server, plan, snapshot, {
			apply: true,
			confirmation: REMOTE_APPLY_CONFIRMATION
		});
		assert.equal(second.idempotency.status, 'already-applied');
		assert.equal(second.apply.committed, false);
		assert.equal(count(server.database, 'accounts'), 3);
	});
});

test('a plan with validation errors never contacts the target', async () => {
	await withServer({}, async (server) => {
		const snapshot = snapshotFromObject({
			collections: {
				accounts: [account({ role: 'invalid-role' })],
				exams: [],
				attempts: [],
				logs: []
			}
		});
		const plan = transformSnapshot(snapshot);
		assert.ok(plan.errors.length > 0);
		await assert.rejects(
			runRemoteImport({
				plan,
				sourceSha256: snapshot.sha256,
				target: server.url,
				token: TOKEN,
				apply: true,
				confirmation: REMOTE_APPLY_CONFIRMATION,
				migrationsDir: MIGRATIONS,
				allowLoopbackTestEndpoint: true
			}),
			(error) => error.code === 'plan-has-errors'
		);
		assert.equal(server.requests.length, 0);
	});
});

test('an empty plan is refused before any connection', async () => {
	await withServer({}, async (server) => {
		const snapshot = snapshotFromObject({
			collections: { accounts: [], exams: [], attempts: [], logs: [] }
		});
		const plan = transformSnapshot(snapshot);
		assert.deepEqual(plan.errors, []);
		await assert.rejects(
			runRemoteImport({
				plan,
				sourceSha256: snapshot.sha256,
				target: server.url,
				token: TOKEN,
				apply: true,
				confirmation: REMOTE_APPLY_CONFIRMATION,
				migrationsDir: MIGRATIONS,
				allowLoopbackTestEndpoint: true
			}),
			(error) => error.code === 'plan-empty'
		);
		assert.equal(server.requests.length, 0);
	});
});

test('writes require the exact confirmation phrase and do not touch the target first', async () => {
	await withServer({}, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		await assert.rejects(
			runImport(server, plan, snapshot, { apply: true, confirmation: 'WRONG' }),
			(error) => error.code === 'remote-confirmation-required'
		);
		assert.equal(server.requests.length, 0);
	});
});

test('production-looking hosts require an exact host acknowledgement', async () => {
	const production = resolveRemoteTarget('libsql://examshield.turso.io');
	assert.equal(production.production, true);
	assert.equal(production.baseUrl, 'https://examshield.turso.io');
	const staging = resolveRemoteTarget('libsql://examshield-staging.turso.io');
	assert.equal(staging.production, false);

	assert.throws(
		() => resolveRemoteTarget('libsql://user:pass@examshield.turso.io'),
		(error) => error.code === 'remote-target-userinfo'
	);
	assert.throws(
		() => resolveRemoteTarget('http://examshield.turso.io'),
		(error) => error.code === 'remote-target-scheme'
	);
	assert.throws(
		() => resolveRemoteTarget('libsql://example.com'),
		(error) => error.code === 'remote-target-host'
	);

	await withServer({}, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		let called = false;
		await assert.rejects(
			runRemoteImport({
				plan,
				sourceSha256: snapshot.sha256,
				target: 'libsql://examshield.turso.io',
				token: TOKEN,
				apply: false,
				migrationsDir: MIGRATIONS,
				transport: async () => {
					called = true;
					throw new Error('must not be called');
				}
			}),
			(error) => error.code === 'remote-production-confirmation-required'
		);
		assert.equal(called, false);
		// Keep the loopback server variable referenced for clarity.
		assert.equal(server.requests.length, 0);
	});
});

test('token files must be owner-only regular files and never .env', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-remote-token-'));
	try {
		const tokenPath = join(directory, 'token');
		await writeFile(tokenPath, `${TOKEN}\n`, { mode: 0o600 });
		await chmod(tokenPath, 0o600);
		assert.equal(await readTokenFile(tokenPath), TOKEN);

		await chmod(tokenPath, 0o644);
		await assert.rejects(
			() => readTokenFile(tokenPath),
			(error) => error.code === 'remote-token-permissions'
		);

		const envPath = join(directory, '.env');
		await writeFile(envPath, TOKEN, { mode: 0o600 });
		await chmod(envPath, 0o600);
		await assert.rejects(
			() => readTokenFile(envPath),
			(error) => error.code === 'remote-token-file-env'
		);

		const linkPath = join(directory, 'token-link');
		await symlink(tokenPath, linkPath);
		await assert.rejects(
			() => readTokenFile(linkPath),
			(error) => error.code === 'remote-token-symlink'
		);
	} finally {
		await rm(directory, { recursive: true, force: true });
	}
});

test('reports never contain row values, password hashes, URLs, or tokens', async () => {
	await withServer({}, async (server) => {
		const snapshot = await readFixtureSnapshot();
		const plan = planFor(snapshot);
		const report = await runImport(server, plan, snapshot, {
			apply: true,
			confirmation: REMOTE_APPLY_CONFIRMATION
		});
		const serialized = `${JSON.stringify(report)} ${server.requests.map((request) => request.sql).join(' ')}`;
		for (const secret of [...PII, TOKEN]) {
			assert.equal(serialized.includes(secret), false, secret);
		}
		assert.equal(serialized.includes(server.url), false, 'the full endpoint is not reported');
	});
});

test('CLI argument parsing and production gating fail before any connection', async () => {
	assert.throws(() => parseRemoteApplyArgs(['--nonsense']), /Unknown argument/);
	assert.throws(() => parseRemoteApplyArgs(['--target']), /Missing value/);
	const parsed = parseRemoteApplyArgs([
		'--input',
		'snapshot.json',
		'--target',
		'libsql://examshield-staging.turso.io',
		'--token-file',
		'token',
		'--apply',
		'--confirm',
		REMOTE_APPLY_CONFIRMATION
	]);
	assert.equal(parsed.apply, true);
	assert.equal(parsed.confirm, REMOTE_APPLY_CONFIRMATION);

	const help = await runCli(['--help']);
	assert.equal(help.code, 0);
	assert.match(help.stdout, new RegExp(REMOTE_APPLY_CONFIRMATION));

	const noConfirm = await runCli([
		'--input',
		FIXTURE_PATH,
		'--target',
		'libsql://examshield-test.turso.io',
		'--token-file',
		join(tmpdir(), 'unused-token'),
		'--apply'
	]);
	assert.equal(noConfirm.code, 2);
	assert.match(noConfirm.stderr, /Apply requires/);

	const production = await runCli([
		'--input',
		FIXTURE_PATH,
		'--target',
		'libsql://examshield.turso.io',
		'--token-file',
		join(tmpdir(), 'unused-token')
	]);
	assert.equal(production.code, 3);
	assert.match(production.stderr, /confirm-production/);

	const plainHttp = await runCli([
		'--input',
		FIXTURE_PATH,
		'--target',
		'http://examshield.turso.io',
		'--token-file',
		join(tmpdir(), 'unused-token')
	]);
	assert.equal(plainHttp.code, 3);
	assert.match(plainHttp.stderr, /Plain HTTP is refused/);
});

/** @param {string[]} args */
async function runCli(args) {
	try {
		const result = await exec(process.execPath, [CLI, ...args], { encoding: 'utf8' });
		return { code: 0, ...result };
	} catch (error) {
		return {
			code: typeof error.code === 'number' ? error.code : 1,
			stdout: String(error.stdout ?? ''),
			stderr: String(error.stderr ?? '')
		};
	}
}
