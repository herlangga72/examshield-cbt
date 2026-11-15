#!/usr/bin/env node
/**
 * Guarded remote Turso import for a reviewed offline migration plan.
 *
 * The default mode is a dry run: connect, verify the target, verify the plan,
 * and roll back without writing. A write requires an explicit confirmation
 * phrase and, for a production-looking host, a second acknowledgement of the
 * exact host name.
 *
 * Safety properties:
 *  - the target must already have exactly the reviewed schema and ledger;
 *  - every application table must be empty unless the same import ledger row
 *    proves that this exact import already committed;
 *  - all reads and writes run in one `BEGIN IMMEDIATE` transaction on a single
 *    Hrana stream;
 *  - every value is bound as a parameter, never interpolated into SQL;
 *  - the tool verifies row counts and a full row digest before commit;
 *  - an internal ledger row makes a rerun idempotent after an uncertain commit;
 *  - output never contains tokens, password hashes, names, NISN, PINs, URLs
 *    from document data, or database error text.
 *
 * The module accepts an injected transport and a loopback-only test endpoint
 * for the synthetic test suite. The CLI never enables either.
 */

import { createHash } from 'node:crypto';
import { lstat, readFile } from 'node:fs/promises';
import { basename, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { pathToFileURL } from 'node:url';

import { TARGET_MIGRATIONS, TOOL_VERSION } from './lib/constants.mjs';
import { MigrationError, errorMessage } from './lib/errors.mjs';
import { buildSqlBundle } from './lib/sql.mjs';
import { loadSnapshot } from './lib/snapshot.mjs';
import { transformSnapshot } from './lib/transform.mjs';

export const REMOTE_APPLY_VERSION = '1.0.0';

/** Exact phrase required before any remote write. */
export const REMOTE_APPLY_CONFIRMATION = 'APPLY_REMOTE_TURSO_IMPORT';

/** Internal, tool-owned ledger table. It is not application data. */
export const IMPORT_LEDGER_TABLE = 'examshield_import_ledger';

/** Tables that hold user data and must be empty before a fresh import. */
export const APP_TABLES = Object.freeze(['accounts', 'exams', 'attempts', 'logs', 'settings']);

/** Deterministic insert order. */
export const TABLE_ORDER = Object.freeze(['accounts', 'exams', 'attempts', 'logs', 'settings']);

const RATE_LIMIT_TABLE = 'rate_limit_buckets';
const MONITORING_TABLE = 'monitoring_revision';
const TURSO_SYSTEM_TABLES = new Set(['__turso_internal_mvcc_meta']);
const TOKEN_PATTERN = /^[\x21-\x7e]{16,16384}$/;
const HASH_PATTERN = /^[0-9a-f]{64}$/;
const IDENTIFIER_PATTERN = /^[A-Za-z_][A-Za-z0-9_]*$/;
const NON_PRODUCTION_HOST = /(^|[.-])(staging|stage|test|tests|dev|development|qa|preview|local)([.-]|$)/i;
const LOOPBACK_HOSTS = new Set(['127.0.0.1', '::1', 'localhost']);

/**
 * SQLite reserved words. A quoted identifier that happens to be a keyword must
 * remain distinguishable from the bare keyword token.
 */
const SQLITE_KEYWORDS = new Set(
	`abort action add after all alter always analyze and as asc attach autoincrement
	before begin between by cascade case cast check collate column commit conflict
	constraint create cross current current_date current_time current_timestamp database
	default deferrable deferred delete desc detach distinct do drop each else end escape
	except exclude exclusive exists explain fail filter first following for foreign from
	full generated glob group groups having if ignore immediate in index indexed initially
	inner insert instead intersect into is isnull join key last left like limit match
	materialized natural no not nothing notnull null nulls of offset on or order others
	outer over partition plan pragma preceding primary query raise range recursive
	references regexp reindex release rename replace restrict right rollback row rows
	savepoint select set table temp temporary then ties to transaction trigger unbounded
	union unique update using vacuum values view virtual when where window with without`
		.split(/\s+/)
);

const USAGE = `ExamShield guarded remote Turso import (v${REMOTE_APPLY_VERSION})

Usage:
  node scripts/migrate-firestore/remote-apply.mjs \\
    --input <snapshot.json> \\
    --target <libsql://host.turso.io> \\
    --token-file <owner-only-file> \\
    [--apply --confirm ${REMOTE_APPLY_CONFIRMATION}] \\
    [--confirm-production <exact-host>]

Required:
  --input <snapshot.json>       Local snapshot already validated by the offline
                                planner (snapshot or directory forms).
  --target <url>                Explicit libsql:// or https:// Turso URL. The
                                host must be on turso.io. URLs with userinfo,
                                paths, queries, or fragments are refused.
  --token-file <file>           Owner-only regular file (0600/0400) containing
                                one short-lived database token. Never printed.

Write gate:
  --apply                       Perform the import. Without it the mode is a
                                read-only dry run that rolls back.
  --confirm ${REMOTE_APPLY_CONFIRMATION}
                                Required with --apply.
  --confirm-production <host>   Required for a host that does not look like a
                                staging/test/dev/qa database. The value must be
                                the exact target host name.

Planner options:
  --allow-dropped-fields
  --fill-missing-timestamps <iso>
  --strict-relationships

Output:
  --json                        Print the redacted report as JSON.
  --quiet                       Print only the final status.
  --help                        Show this help.

Safety:
  * Dry run is the default and writes nothing.
  * The target schema and migration ledger must match the reviewed migrations
    exactly. Any unexpected schema object fails closed.
  * Any application row fails closed unless the exact import ledger proves this
    same import already committed, in which case the rerun is a verified no-op.
  * All rows and verification run in one BEGIN IMMEDIATE transaction.
  * Inserted values are bound parameters. SQL text contains only identifiers.
  * No .env read, no ambient credentials, no token or value logging.

Exit codes: 0 success, 1 plan validation blockers, 2 usage error,
3 guard or remote failure.
`;

const LEDGER_COLUMNS = Object.freeze([
	'id',
	'source_sha256',
	'data_sha256',
	'row_digest',
	'counts_json',
	'imported_at'
]);

const LEDGER_DDL = `CREATE TABLE ${IMPORT_LEDGER_TABLE} (
    id            INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    source_sha256 TEXT NOT NULL CHECK (length(source_sha256) = 64),
    data_sha256   TEXT NOT NULL CHECK (length(data_sha256) = 64),
    row_digest    TEXT NOT NULL CHECK (length(row_digest) = 64),
    counts_json   TEXT NOT NULL,
    imported_at   TEXT NOT NULL
)`;

/**
 * @typedef {{
 *   host: string,
 *   baseUrl: string,
 *   production: boolean,
 *   scheme: 'https'
 * }} RemoteTarget
 */

/**
 * Validate an explicit remote target. `libsql://` is mapped to HTTPS; plain
 * HTTP is accepted only for injected loopback tests.
 *
 * @param {unknown} value
 * @param {{allowLoopbackTestEndpoint?: boolean}} [options]
 * @returns {RemoteTarget}
 */
export function resolveRemoteTarget(value, options = {}) {
	if (typeof value !== 'string' || value.trim() === '') {
		throw new MigrationError('remote-target-missing', '--target requires an explicit database URL.');
	}
	const raw = value.trim();
	let parsed;
	try {
		parsed = new URL(raw);
	} catch (error) {
		throw new MigrationError('remote-target-invalid', 'The target is not a valid URL.', { cause: error });
	}

	const allowLoopback = options.allowLoopbackTestEndpoint === true;
	const loopback =
		allowLoopback && parsed.protocol === 'http:' && LOOPBACK_HOSTS.has(parsed.hostname.toLowerCase());
	if (!loopback && parsed.protocol !== 'libsql:' && parsed.protocol !== 'https:') {
		throw new MigrationError(
			'remote-target-scheme',
			'Only libsql:// and https:// targets are accepted. Plain HTTP is refused.'
		);
	}
	if (parsed.username || parsed.password) {
		throw new MigrationError('remote-target-userinfo', 'Target URLs must not embed credentials.');
	}
	if (parsed.pathname && parsed.pathname !== '/') {
		throw new MigrationError('remote-target-path', 'Target URLs must not contain a path.');
	}
	if (parsed.search || parsed.hash) {
		throw new MigrationError('remote-target-query', 'Target URLs must not contain a query or fragment.');
	}
	if (!loopback && parsed.port) {
		throw new MigrationError('remote-target-port', 'Target URLs must not use an explicit port.');
	}

	const host = parsed.hostname.toLowerCase();
	if (!loopback && !host.endsWith('.turso.io')) {
		throw new MigrationError('remote-target-host', 'The target host must be a turso.io database host.');
	}

	const baseUrl = loopback ? `http://${parsed.host}` : `https://${host}`;
	return {
		host,
		baseUrl,
		production: loopback ? false : !NON_PRODUCTION_HOST.test(host),
		scheme: 'https'
	};
}

/**
 * Read a short-lived token from an owner-only regular file. The value is never
 * included in an error.
 *
 * @param {string} path
 * @returns {Promise<string>}
 */
export async function readTokenFile(path) {
	const resolved = resolve(path);
	if (basename(resolved) === '.env' || resolved.includes('/.env')) {
		throw new MigrationError('remote-token-file-env', 'Refusing to read a token from a .env path.');
	}
	let info;
	try {
		info = await lstat(resolved);
	} catch (error) {
		throw new MigrationError('remote-token-unreadable', 'The token file cannot be read.', {
			cause: error
		});
	}
	if (info.isSymbolicLink()) {
		throw new MigrationError('remote-token-symlink', 'The token file must not be a symlink.');
	}
	if (!info.isFile()) {
		throw new MigrationError('remote-token-not-file', 'The token file must be a regular file.');
	}
	if ((info.mode & 0o077) !== 0 || (info.mode & 0o400) === 0) {
		throw new MigrationError(
			'remote-token-permissions',
			'The token file must be owner-readable only (mode 0600 or 0400).'
		);
	}
	const contents = (await readFile(resolved, 'utf8')).trim();
	if (!TOKEN_PATTERN.test(contents)) {
		throw new MigrationError('remote-token-invalid', 'The token file does not contain one valid token.');
	}
	return contents;
}

/**
 * Parse CLI arguments. Exported for tests.
 * @param {string[]} argv
 */
export function parseRemoteApplyArgs(argv) {
	const options = {
		input: null,
		target: null,
		tokenFile: null,
		apply: false,
		confirm: null,
		confirmProduction: null,
		allowDroppedFields: false,
		fillMissingTimestamps: null,
		strictRelationships: false,
		migrations: 'backend/migrations',
		json: false,
		quiet: false,
		help: false
	};

	for (let index = 0; index < argv.length; index += 1) {
		const argument = argv[index];
		const next = () => {
			index += 1;
			if (index >= argv.length) {
				throw new MigrationError('usage', `Missing value for ${argument}.`);
			}
			return argv[index];
		};
		switch (argument) {
			case '--input':
				options.input = next();
				break;
			case '--target':
				options.target = next();
				break;
			case '--token-file':
				options.tokenFile = next();
				break;
			case '--apply':
				options.apply = true;
				break;
			case '--confirm':
				options.confirm = next();
				break;
			case '--confirm-production':
				options.confirmProduction = next();
				break;
			case '--allow-dropped-fields':
				options.allowDroppedFields = true;
				break;
			case '--fill-missing-timestamps':
				options.fillMissingTimestamps = next();
				break;
			case '--strict-relationships':
				options.strictRelationships = true;
				break;
			case '--migrations':
				options.migrations = next();
				break;
			case '--json':
				options.json = true;
				break;
			case '--quiet':
				options.quiet = true;
				break;
			case '--help':
			case '-h':
				options.help = true;
				break;
			default:
				throw new MigrationError('usage', `Unknown argument: ${argument}`);
		}
	}
	return options;
}

/**
 * Create the expected schema and migration ledger by applying the reviewed
 * migrations to a throwaway in-memory database. Nothing remote is contacted.
 *
 * @param {string} migrationsDir
 */
export async function buildExpectedSchema(migrationsDir) {
	const directory = resolve(migrationsDir);
	const files = [];
	for (const name of TARGET_MIGRATIONS) {
		let text;
		try {
			text = await readFile(resolve(directory, name), 'utf8');
		} catch (error) {
			throw new MigrationError('migration-file-missing', `Missing target migration ${name}.`, {
				cause: error
			});
		}
		files.push({
			name,
			version: name.replace(/\.sql$/i, ''),
			checksum: sha256Hex(text),
			sql: text
		});
	}

	let database;
	try {
		database = new DatabaseSync(':memory:');
	} catch (error) {
		throw new MigrationError(
			'node-sqlite-unavailable',
			'Schema verification requires a Node runtime with the built-in node:sqlite module.',
			{cause: error}
		);
	}

	try {
		for (const file of files) database.exec(file.sql);
		const objects = schemaObjects(database);
		const tables = tableColumns(database, objects);
		return {
			objects,
			tables,
			ledger: files.map(({ version, checksum }) => ({ version, checksum })),
			ledgerColumns: ledgerColumnShape()
		};
	} finally {
		database.close();
	}
}

/** @param {string} text */
function sha256Hex(text) {
	return createHash('sha256').update(text).digest('hex');
}

/**
 * @param {DatabaseSync} database
 * @returns {{type: string, name: string, tblName: string, sql: string}[]}
 */
function schemaObjects(database) {
	const rows = database
		.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
		.all();
	const objects = [];
	for (const row of rows) {
		const name = String(row.name);
		if (name.startsWith('sqlite_')) continue;
		if (row.sql === null || row.sql === undefined) continue;
		objects.push({
			type: String(row.type),
			name,
			tblName: String(row.tbl_name),
			sql: canonicalizeSql(row.sql)
		});
	}
	return objects;
}

/**
 * @param {DatabaseSync} database
 * @param {{type: string, name: string}[]} objects
 */
function tableColumns(database, objects) {
	const tables = new Map();
	for (const object of objects) {
		if (object.type !== 'table') continue;
		tables.set(object.name, readTableColumns(database, object.name));
	}
	return tables;
}

/**
 * @param {DatabaseSync} database
 * @param {string} table
 */
function readTableColumns(database, table) {
	if (!IDENTIFIER_PATTERN.test(table)) return [];
	const rows = database.prepare(`PRAGMA table_info("${escapeIdentifier(table)}")`).all();
	return rows.map((row) => ({
		name: String(row.name),
		type: String(row.type ?? '').toUpperCase(),
		notnull: Number(row.notnull),
		default: normalizeDefault(row.dflt_value),
		pk: Number(row.pk)
	}));
}

/** Expected shape of the tool-owned ledger table. */
function ledgerColumnShape() {
	return [
		{ name: 'id', type: 'INTEGER', notnull: 1, default: null, pk: 1 },
		{ name: 'source_sha256', type: 'TEXT', notnull: 1, default: null, pk: 0 },
		{ name: 'data_sha256', type: 'TEXT', notnull: 1, default: null, pk: 0 },
		{ name: 'row_digest', type: 'TEXT', notnull: 1, default: null, pk: 0 },
		{ name: 'counts_json', type: 'TEXT', notnull: 1, default: null, pk: 0 },
		{ name: 'imported_at', type: 'TEXT', notnull: 1, default: null, pk: 0 }
	];
}

/** @param {unknown} value */
function normalizeDefault(value) {
	if (value === null || value === undefined) return null;
	return stripOuterParentheses(canonicalSqlTokens(value)).join('\u0001');
}

/**
 * Canonicalize SQLite schema SQL into a token stream that is insensitive to
 * comments, whitespace, identifier quoting, and keyword/identifier case, while
 * preserving the semantic tokens themselves.
 *
 * String literals, blob literals, numeric literals, quoted non-simple
 * identifiers, and operators are preserved. Comments are removed only when
 * they are outside a quoted token. A trailing statement terminator is ignored.
 *
 * @param {unknown} value
 * @returns {string}
 */
export function canonicalizeSql(value) {
	return canonicalSqlTokens(value).join('\u0001');
}

/**
 * Tokenize and apply only reviewed, semantics-preserving normalizations:
 *  - `!=` and `<>` are the same SQLite operator;
 *  - adjacent column constraints `PRIMARY KEY NOT NULL` and
 *    `NOT NULL PRIMARY KEY` are order-equivalent.
 *
 * @param {unknown} value
 * @returns {string[]}
 */
function canonicalSqlTokens(value) {
	const sql = String(value ?? '');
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
			const parsed = readQuoted(sql, index, "'");
			tokens.push(`str:${JSON.stringify(parsed.value)}`);
			index = parsed.end;
			continue;
		}

		if ((character === 'x' || character === 'X') && sql[index + 1] === "'") {
			const parsed = readQuoted(sql, index + 1, "'");
			tokens.push(`blob:${asciiLower(parsed.value)}`);
			index = parsed.end;
			continue;
		}

		if (character === '"') {
			const parsed = readQuoted(sql, index, '"');
			tokens.push(identifierToken(parsed.value));
			index = parsed.end;
			continue;
		}

		if (character === '`') {
			const parsed = readQuoted(sql, index, '`');
			tokens.push(identifierToken(parsed.value));
			index = parsed.end;
			continue;
		}

		if (character === '[') {
			const close = sql.indexOf(']', index + 1);
			const end = close === -1 ? sql.length : close;
			tokens.push(identifierToken(sql.slice(index + 1, end)));
			index = close === -1 ? sql.length : close + 1;
			continue;
		}

		if (isDigit(character) || (character === '.' && isDigit(sql[index + 1]))) {
			const match = /^(?:0[xX][0-9a-fA-F]+|(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?)/.exec(
				sql.slice(index)
			);
			if (match) {
				tokens.push(`num:${match[0].toLowerCase()}`);
				index += match[0].length;
				continue;
			}
		}

		if (isWordStart(character)) {
			let end = index + 1;
			while (end < sql.length && isWordPart(sql[end])) end += 1;
			tokens.push(`word:${asciiLower(sql.slice(index, end))}`);
			index = end;
			continue;
		}

		const operator = readOperator(sql, index);
		tokens.push(`op:${operator}`);
		index += operator.length;
	}

	while (tokens.length > 0 && tokens[tokens.length - 1] === 'op:;') {
		tokens.pop();
	}

	for (let position = 0; position < tokens.length; position += 1) {
		if (tokens[position] === 'op:!=') tokens[position] = 'op:<>';
	}

	for (let position = 0; position + 3 < tokens.length; position += 1) {
		if (
			tokens[position] === 'word:primary' &&
			tokens[position + 1] === 'word:key' &&
			tokens[position + 2] === 'word:not' &&
			tokens[position + 3] === 'word:null'
		) {
			tokens.splice(
				position,
				4,
				'word:not',
				'word:null',
				'word:primary',
				'word:key'
			);
			position += 3;
		}
	}

	return tokens;
}

/**
 * Remove parentheses that wrap the entire expression. This is used only for
 * PRAGMA `dflt_value` expressions, where hosted SQLite may add a redundant
 * outer pair. A partially wrapping pair such as `(a) + (b)` is not changed.
 * @param {string[]} tokens
 */
function stripOuterParentheses(tokens) {
	let result = tokens;
	while (result.length >= 2 && result[0] === 'op:(' && result[result.length - 1] === 'op:)') {
		let depth = 0;
		let wrapsWholeExpression = true;
		for (let index = 0; index < result.length; index += 1) {
			if (result[index] === 'op:(') depth += 1;
			if (result[index] === 'op:)') {
				depth -= 1;
				if (depth < 0) {
					wrapsWholeExpression = false;
					break;
				}
				if (depth === 0 && index !== result.length - 1) {
					wrapsWholeExpression = false;
					break;
				}
			}
		}
		if (!wrapsWholeExpression || depth !== 0) break;
		result = result.slice(1, -1);
	}
	return result;
}

/**
 * Read a single- or double-quote delimited token. SQLite escapes a quote by
 * doubling it. Unterminated tokens consume the rest of the input and therefore
 * compare unequal to a valid token stream.
 * @param {string} sql
 * @param {number} start index of the opening quote
 * @param {string} quote
 */
function readQuoted(sql, start, quote) {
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

/** @param {string} value */
function identifierToken(value) {
	const lower = asciiLower(value);
	if (/^[a-z_][a-z0-9_]*$/.test(lower) && !SQLITE_KEYWORDS.has(lower)) {
		return `word:${lower}`;
	}
	return `qid:${JSON.stringify(lower)}`;
}

/** @param {string} sql @param {number} index */
function readOperator(sql, index) {
	for (const operator of ['->>', '->', '||', '<<', '>>', '<=', '>=', '==', '!=', '<>']) {
		if (sql.startsWith(operator, index)) return operator;
	}
	return sql[index];
}

/** @param {string} value */
function asciiLower(value) {
	return value.replace(/[A-Z]/g, (character) =>
		String.fromCharCode(character.charCodeAt(0) + 32)
	);
}

/** @param {string} character */
function isDigit(character) {
	return character >= '0' && character <= '9';
}

/** @param {string} character */
function isWordStart(character) {
	return (
		(character >= 'a' && character <= 'z') ||
		(character >= 'A' && character <= 'Z') ||
		character === '_' ||
		character.codePointAt(0) > 0x7f
	);
}

/** @param {string} character */
function isWordPart(character) {
	return isWordStart(character) || isDigit(character) || character === '$';
}

/** @param {string} value */
function escapeIdentifier(value) {
	return value.replaceAll('"', '""');
}

/**
 * Hrana v2 over HTTP client. One baton identifies one stateful stream, which
 * is what makes the explicit transaction span multiple HTTP requests.
 */
class HranaClient {
	/**
	 * @param {{baseUrl: string, token: string, transport: Function, timeoutMs: number}} options
	 */
	constructor(options) {
		this.baseUrl = options.baseUrl;
		this.token = options.token;
		this.transport = options.transport;
		this.timeoutMs = options.timeoutMs;
	}

	/** @param {string|null} baton @param {unknown[]} requests */
	async pipeline(baton, requests) {
		const body = JSON.stringify({ baton, requests });
		let response;
		try {
			response = await this.transport(`${this.baseUrl}/v2/pipeline`, {
				method: 'POST',
				headers: {
					authorization: `Bearer ${this.token}`,
					'content-type': 'application/json'
				},
				body,
				redirect: 'error',
				signal: AbortSignal.timeout(this.timeoutMs)
			});
		} catch (error) {
			throw new MigrationError(
				'remote-transport-failed',
				'The remote database request failed. The transaction may be uncommitted; rerun to verify.',
				{cause: error}
			);
		}

		if (!response || typeof response.status !== 'number') {
			throw new MigrationError('remote-transport-failed', 'The remote database returned no response.');
		}
		if (response.status === 401 || response.status === 403) {
			throw new MigrationError('remote-unauthorized', 'The remote database rejected the token.');
		}
		if (response.status < 200 || response.status >= 300) {
			throw new MigrationError('remote-http-error', `The remote database returned HTTP ${response.status}.`);
		}

		let parsed;
		const text = await response.text();
		try {
			parsed = JSON.parse(text);
		} catch (error) {
			throw new MigrationError('remote-response-invalid', 'The remote response was not valid JSON.', {
				cause: error
			});
		}
		if (!parsed || !Array.isArray(parsed.results)) {
			throw new MigrationError('remote-response-invalid', 'The remote response did not contain results.');
		}
		if (parsed.base_url) {
			let base;
			try {
				base = new URL(parsed.base_url);
			} catch {
				throw new MigrationError('remote-base-url-rejected', 'The remote server returned an invalid base URL.');
			}
			if (base.origin !== new URL(this.baseUrl).origin) {
				throw new MigrationError(
					'remote-base-url-rejected',
					'The remote server redirected the stream to a different origin; refusing to send the token.'
				);
			}
		}
		return { baton: parsed.baton ?? null, results: parsed.results };
	}
}

/**
 * @param {{type?: string, response?: {type?: string, result?: any}, error?: {code?: string}}} result
 * @param {string} step
 */
function checkStatementResult(result, step) {
	if (!result || result.type !== 'ok' || result.response?.type !== 'execute') {
		const code = typeof result?.error?.code === 'string' ? result.error.code : 'unknown';
		throw new MigrationError(
			'remote-statement-failed',
			`The remote database rejected a ${step} statement (code ${sanitizeCode(code)}).`
		);
	}
	return result.response.result ?? {};
}

/**
 * @param {string} code
 */
function sanitizeCode(code) {
	return /^[A-Za-z0-9_.-]{1,64}$/.test(code) ? code : 'unknown';
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {string} sql
 * @param {unknown[]} [args]
 */
async function execute(client, baton, sql, args = []) {
	const response = await client.pipeline(baton, [
		{
			type: 'execute',
			stmt: { sql, args: args.map(encodeValue), named_args: [], want_rows: false }
		}
	]);
	const result = checkStatementResult(response.results[0], 'write');
	return {
		baton: response.baton,
		affected: Number(result.affected_row_count ?? 0)
	};
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {string} sql
 * @param {unknown[]} [args]
 */
async function query(client, baton, sql, args = []) {
	const response = await client.pipeline(baton, [
		{
			type: 'execute',
			stmt: { sql, args: args.map(encodeValue), named_args: [], want_rows: true }
		}
	]);
	const result = checkStatementResult(response.results[0], 'read');
	const columns = Array.isArray(result.cols)
		? result.cols.map((column) => String(column?.name ?? ''))
		: [];
	const rows = Array.isArray(result.rows) ? result.rows : [];
	return {
		baton: response.baton,
		rows: rows.map((row) => decodeRow(columns, row))
	};
}

/**
 * @param {string[]} columns
 * @param {unknown[]} row
 */
function decodeRow(columns, row) {
	const output = {};
	for (let index = 0; index < columns.length; index += 1) {
		output[columns[index]] = decodeValue(row[index]);
	}
	return output;
}

/** @param {unknown} value */
function encodeValue(value) {
	if (value === null || value === undefined) return { type: 'null' };
	if (typeof value === 'boolean') return { type: 'integer', value: value ? '1' : '0' };
	if (typeof value === 'number') {
		if (!Number.isSafeInteger(value)) {
			throw new MigrationError('remote-value-unsupported', 'A numeric value is not a safe integer.');
		}
		return { type: 'integer', value: String(value) };
	}
	if (typeof value === 'string') return { type: 'text', value };
	throw new MigrationError('remote-value-unsupported', 'A value has an unsupported type.');
}

/** @param {unknown} value */
function decodeValue(value) {
	if (!value || typeof value !== 'object') {
		throw new MigrationError('remote-value-invalid', 'The remote database returned an invalid value.');
	}
	const typed = /** @type {Record<string, unknown>} */ (value);
	switch (typed.type) {
		case 'null':
			return null;
		case 'integer': {
			const number = Number(typed.value);
			if (!Number.isSafeInteger(number)) {
				throw new MigrationError('remote-value-invalid', 'The remote database returned an unsafe integer.');
			}
			return number;
		}
		case 'float':
			return Number(typed.value);
		case 'text':
			return String(typed.value);
		default:
			throw new MigrationError('remote-value-invalid', 'The remote database returned an unsupported value.');
	}
}

/** @param {HranaClient} client @param {string|null} baton */
async function readSchema(client, baton) {
	const response = await query(
		client,
		baton,
		"SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name"
	);
	baton = response.baton;
	const objects = [];
	for (const row of response.rows) {
		const name = String(row.name);
		if (name.startsWith('sqlite_')) continue;
		if (row.sql === null || row.sql === undefined) continue;
		objects.push({
			type: String(row.type),
			name,
			tblName: String(row.tbl_name),
			sql: canonicalizeSql(row.sql)
		});
	}

	const tables = new Map();
	for (const object of objects) {
		if (object.type !== 'table') continue;
		if (!IDENTIFIER_PATTERN.test(object.name)) continue;
		const info = await query(client, baton, `PRAGMA table_info("${escapeIdentifier(object.name)}")`);
		baton = info.baton;
		tables.set(
			object.name,
			info.rows.map((row) => ({
				name: String(row.name),
				type: String(row.type ?? '').toUpperCase(),
				notnull: Number(row.notnull),
				default: normalizeDefault(row.dflt_value),
				pk: Number(row.pk)
			}))
		);
	}
	return { baton, objects, tables };
}

/**
 * Compare the expected and actual schema. Only engine bookkeeping and the
 * exact tool-owned ledger table may be extra. Everything else fails closed.
 *
 * @param {Awaited<ReturnType<typeof buildExpectedSchema>>} expected
 * @param {{objects: any[], tables: Map<string, any[]>}} actual
 * @param {{allowLedger: boolean}} options
 */
function diffSchema(expected, actual, options) {
	const issues = [];
	const expectedMap = new Map(expected.objects.map((object) => [`${object.type}:${object.name}`, object]));
	const actualMap = new Map(actual.objects.map((object) => [`${object.type}:${object.name}`, object]));

	for (const [key, object] of expectedMap) {
		const found = actualMap.get(key);
		if (!found) {
			issues.push({ code: 'target-schema-missing', object: object.name, type: object.type });
			continue;
		}
		if (found.tblName !== object.tblName) {
			issues.push({ code: 'target-schema-mismatch', object: object.name, type: object.type });
			continue;
		}
		if (found.sql !== object.sql) {
			issues.push({ code: 'target-schema-mismatch', object: object.name, type: object.type });
			continue;
		}
		if (object.type === 'table' && !sameColumns(expected.tables.get(object.name), actual.tables.get(object.name))) {
			issues.push({ code: 'target-schema-columns', object: object.name, type: object.type });
		}
	}

	for (const [key, object] of actualMap) {
		if (expectedMap.has(key)) continue;
		if (TURSO_SYSTEM_TABLES.has(object.name)) continue;
		if (options.allowLedger && object.type === 'table' && object.name === IMPORT_LEDGER_TABLE) {
			if (!sameColumns(expected.ledgerColumns, actual.tables.get(object.name))) {
				issues.push({ code: 'target-ledger-invalid', object: object.name, type: 'table' });
			}
			continue;
		}
		issues.push({ code: 'target-schema-unexpected', object: object.name, type: object.type });
	}

	return issues;
}

/**
 * @param {{name:string,type:string,notnull:number,default:string|null,pk:number}[]|undefined} left
 * @param {{name:string,type:string,notnull:number,default:string|null,pk:number}[]|undefined} right
 */
function sameColumns(left, right) {
	if (!left || !right || left.length !== right.length) return false;
	for (let index = 0; index < left.length; index += 1) {
		const a = left[index];
		const b = right[index];
		if (
			a.name !== b.name ||
			a.type !== b.type ||
			a.notnull !== b.notnull ||
			a.default !== b.default ||
			a.pk !== b.pk
		) {
			return false;
		}
	}
	return true;
}

/**
 * Inspect the target inside the open transaction.
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {Awaited<ReturnType<typeof buildExpectedSchema>>} expected
 * @param {{allowLedger: boolean}} options
 */
async function inspectTarget(client, baton, expected, options) {
	const schemaResponse = await readSchema(client, baton);
	baton = schemaResponse.baton;
	const schemaIssues = diffSchema(expected, schemaResponse, options);
	const ledgerPresent = schemaResponse.objects.some(
		(object) => object.type === 'table' && object.name === IMPORT_LEDGER_TABLE
	);

	// A missing or unexpected schema can make the remaining reads fail. Report
	// the schema issue instead of masking it with a statement error.
	if (schemaIssues.length > 0) {
		return {
			baton,
			schemaIssues,
			ledgerIssues: [],
			counts: Object.fromEntries(APP_TABLES.map((table) => [table, 0])),
			rateLimitRows: 0,
			monitoring: [],
			importLedger: null,
			ledgerPresent
		};
	}

	const ledger = await query(
		client,
		baton,
		'SELECT version, checksum FROM schema_migrations ORDER BY version'
	);
	baton = ledger.baton;
	const ledgerIssues = [];
	if (ledger.rows.length !== expected.ledger.length) {
		ledgerIssues.push({ code: 'target-ledger-mismatch' });
	} else {
		for (let index = 0; index < expected.ledger.length; index += 1) {
			if (
				ledger.rows[index]?.version !== expected.ledger[index].version ||
				ledger.rows[index]?.checksum !== expected.ledger[index].checksum
			) {
				ledgerIssues.push({ code: 'target-ledger-mismatch' });
				break;
			}
		}
	}

	const counts = {};
	for (const table of APP_TABLES) {
		const result = await readCount(client, baton, table);
		baton = result.baton;
		counts[table] = result.value;
	}

	const rateLimit = await readCount(client, baton, RATE_LIMIT_TABLE);
	baton = rateLimit.baton;
	const rateLimitRows = rateLimit.value;

	const monitoring = await query(client, baton, `SELECT id, revision FROM ${MONITORING_TABLE} ORDER BY id`);
	baton = monitoring.baton;

	let importLedger = null;
	if (ledgerPresent) {
		const result = await query(
			client,
			baton,
			`SELECT ${LEDGER_COLUMNS.join(', ')} FROM ${IMPORT_LEDGER_TABLE} ORDER BY id`
		);
		baton = result.baton;
		importLedger = result.rows;
	}

	return {
		baton,
		schemaIssues,
		ledgerIssues,
		counts,
		rateLimitRows,
		monitoring: monitoring.rows,
		importLedger,
		ledgerPresent
	};
}

/**
 * @param {ReturnType<typeof inspectTarget> extends Promise<infer T> ? T : never} state
 * @param {{sourceSha256:string,dataSha256:string,rowDigest:string,counts:Record<string,number>}} identity
 */
function classifyTarget(state, identity) {
	if (state.schemaIssues.length > 0 || state.ledgerIssues.length > 0) {
		return { kind: 'blocked', issues: [...state.schemaIssues, ...state.ledgerIssues] };
	}
	if (state.rateLimitRows !== 0) {
		return { kind: 'blocked', issues: [{ code: 'target-rate-limit-not-empty' }] };
	}

	const nonEmpty = APP_TABLES.filter((table) => (state.counts[table] ?? 0) > 0);
	const attempts = state.counts.attempts ?? 0;

	if (!state.ledgerPresent) {
		if (nonEmpty.length > 0) {
			return { kind: 'blocked', issues: [{ code: 'target-not-empty', tables: nonEmpty }] };
		}
		const monitoring = state.monitoring[0];
		if (state.monitoring.length !== 1 || Number(monitoring?.id) !== 1 || Number(monitoring?.revision) !== 0) {
			return { kind: 'blocked', issues: [{ code: 'target-revision-not-clean' }] };
		}
		return { kind: 'fresh' };
	}

	if (state.importLedger === null || state.importLedger.length !== 1) {
		return { kind: 'blocked', issues: [{ code: 'target-ledger-invalid' }] };
	}
	const row = state.importLedger[0];
	const expectedCountsJson = countsJson(identity.counts);
	if (
		Number(row.id) !== 1 ||
		row.source_sha256 !== identity.sourceSha256 ||
		row.data_sha256 !== identity.dataSha256 ||
		row.row_digest !== identity.rowDigest ||
		row.counts_json !== expectedCountsJson ||
		typeof row.imported_at !== 'string'
	) {
		return { kind: 'blocked', issues: [{ code: 'target-ledger-mismatch' }] };
	}
	if (nonEmpty.length === 0) {
		return { kind: 'blocked', issues: [{ code: 'target-ledger-without-data' }] };
	}
	for (const table of APP_TABLES) {
		if ((state.counts[table] ?? 0) !== identity.counts[table]) {
			return { kind: 'blocked', issues: [{ code: 'target-count-mismatch', tables: [table] }] };
		}
	}
	const monitoring = state.monitoring[0];
	if (
		state.monitoring.length !== 1 ||
		Number(monitoring?.id) !== 1 ||
		Number(monitoring?.revision) !== attempts
	) {
		return { kind: 'blocked', issues: [{ code: 'target-revision-mismatch' }] };
	}
	return { kind: 'already-applied' };
}

/** @param {Record<string, number>} counts */
function countsJson(counts) {
	const ordered = {};
	for (const table of APP_TABLES) ordered[table] = counts[table] ?? 0;
	return JSON.stringify(ordered);
}

/**
 * Derive the exact insert column list for each table from the plan rows, and
 * enforce that every row has the same keys and no trigger-owned column.
 * @param {ReturnType<typeof transformSnapshot>} plan
 */
function buildInsertSpec(plan) {
	const spec = {};
	for (const table of TABLE_ORDER) {
		const rows = plan.rows[table];
		if (!Array.isArray(rows)) {
			throw new MigrationError('plan-invalid', 'The plan is missing a required table.');
		}
		if (rows.length === 0) {
			spec[table] = { columns: [], rows: [] };
			continue;
		}
		const columns = Object.keys(rows[0]);
		for (const column of columns) {
			if (!IDENTIFIER_PATTERN.test(column)) {
				throw new MigrationError('plan-invalid', 'The plan contains an invalid column name.');
			}
			if (column === 'revision') {
				throw new MigrationError('plan-invalid', 'The plan must not set the trigger-owned revision column.');
			}
		}
		for (const row of rows) {
			const keys = Object.keys(row);
			if (keys.length !== columns.length || keys.some((key, index) => key !== columns[index])) {
				throw new MigrationError('plan-invalid', 'The plan rows for a table have inconsistent columns.');
			}
		}
		spec[table] = {
			columns,
			rows: [...rows].sort(compareRows)
		};
	}
	return spec;
}

/** @param {Record<string, unknown>} left @param {Record<string, unknown>} right */
function compareRows(left, right) {
	const a = String(left.id);
	const b = String(right.id);
	if (a < b) return -1;
	if (a > b) return 1;
	return 0;
}

/** @param {string} table @param {string[]} columns */
function insertSql(table, columns) {
	return `INSERT INTO ${table} (${columns.join(', ')}) VALUES (${columns.map(() => '?').join(', ')})`;
}

/**
 * Expected digest of all planned rows, independent of the remote database.
 * @param {ReturnType<typeof buildInsertSpec>} spec
 */
function digestPlan(spec) {
	const hash = createHash('sha256');
	for (const table of TABLE_ORDER) {
		const { columns, rows } = spec[table];
		hash.update(`${table}\n${JSON.stringify(columns)}\n`);
		for (const row of rows) {
			hash.update(`${JSON.stringify(columns.map((column) => row[column]))}\n`);
		}
	}
	return hash.digest('hex');
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {ReturnType<typeof buildInsertSpec>} spec
 */
async function readBackDigest(client, baton, spec) {
	const hash = createHash('sha256');
	for (const table of TABLE_ORDER) {
		const { columns, rows } = spec[table];
		hash.update(`${table}\n${JSON.stringify(columns)}\n`);
		if (rows.length === 0) continue;
		const select = `SELECT ${columns.join(', ')} FROM ${table} ORDER BY id`;
		const result = await query(client, baton, select);
		baton = result.baton;
		if (result.rows.length !== rows.length) {
			throw new MigrationError('remote-verification-failed', `Row count mismatch for ${table}.`, {
				details: { table }
			});
		}
		for (const row of result.rows) {
			hash.update(`${JSON.stringify(columns.map((column) => row[column]))}\n`);
		}
	}
	return { baton, digest: hash.digest('hex') };
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {Record<string, number>} expected
 */
async function readCounts(client, baton, expected) {
	const counts = {};
	for (const table of APP_TABLES) {
		const result = await readCount(client, baton, table);
		baton = result.baton;
		counts[table] = result.value;
		if (counts[table] !== expected[table]) {
			throw new MigrationError('remote-count-mismatch', `Post-apply row count mismatch for ${table}.`, {
				details: { table }
			});
		}
	}
	return { baton, counts };
}

/**
 * Run one exact count query and require a non-negative safe integer.
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {string} table
 */
async function readCount(client, baton, table) {
	const result = await query(client, baton, `SELECT count(*) AS count FROM ${table}`);
	if (result.rows.length !== 1) {
		throw new MigrationError('remote-count-invalid', 'A required count query did not return exactly one row.', {
			details: { table }
		});
	}
	const value = result.rows[0].count;
	if (!Number.isSafeInteger(value) || value < 0) {
		throw new MigrationError('remote-count-invalid', 'A required count query returned an invalid value.', {
			details: { table }
		});
	}
	return { baton: result.baton, value };
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {ReturnType<typeof buildInsertSpec>} spec
 * @param {number} batchSize
 */
async function insertRows(client, baton, spec, batchSize) {
	let inserted = 0;
	for (const table of TABLE_ORDER) {
		const { columns, rows } = spec[table];
		if (rows.length === 0) continue;
		const sql = insertSql(table, columns);
		for (let offset = 0; offset < rows.length; offset += batchSize) {
			const chunk = rows.slice(offset, offset + batchSize);
			const requests = chunk.map((row) => ({
				type: 'execute',
				stmt: {
					sql,
					args: columns.map((column) => encodeValue(row[column])),
					named_args: [],
					want_rows: false
				}
			}));
			const response = await client.pipeline(baton, requests);
			baton = response.baton;
			if (!baton) {
				throw new MigrationError('remote-stream-closed', 'The remote stream closed during the import.');
			}
			if (response.results.length !== requests.length) {
				throw new MigrationError('remote-response-invalid', 'The remote response omitted statement results.');
			}
			for (let index = 0; index < response.results.length; index += 1) {
				const result = checkStatementResult(response.results[index], 'insert');
				if (Number(result.affected_row_count ?? 0) !== 1) {
					throw new MigrationError('remote-insert-count', `An insert into ${table} did not affect one row.`, {
						details: { table, row: offset + index + 1 }
					});
				}
				inserted += 1;
			}
		}
	}
	return { baton, inserted };
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {string} sourceSha256
 * @param {string} dataSha256
 * @param {string} rowDigest
 * @param {Record<string, number>} counts
 * @param {string} importedAt
 */
async function writeLedger(client, baton, sourceSha256, dataSha256, rowDigest, counts, importedAt) {
	const created = await execute(client, baton, LEDGER_DDL);
	baton = created.baton;
	const inserted = await execute(
		client,
		baton,
		`INSERT INTO ${IMPORT_LEDGER_TABLE} (${LEDGER_COLUMNS.join(', ')}) VALUES (?, ?, ?, ?, ?, ?)`,
		[1, sourceSha256, dataSha256, rowDigest, countsJson(counts), importedAt]
	);
	baton = inserted.baton;
	if (inserted.affected !== 1) {
		throw new MigrationError('remote-ledger-write', 'The import ledger row was not written.');
	}
	const verified = await query(
		client,
		baton,
		`SELECT ${LEDGER_COLUMNS.join(', ')} FROM ${IMPORT_LEDGER_TABLE} WHERE id = 1`
	);
	baton = verified.baton;
	const row = verified.rows[0];
	if (
		!row ||
		row.source_sha256 !== sourceSha256 ||
		row.data_sha256 !== dataSha256 ||
		row.row_digest !== rowDigest ||
		row.counts_json !== countsJson(counts)
	) {
		throw new MigrationError('remote-ledger-write', 'The import ledger row did not verify.');
	}
	return baton;
}

/**
 * Check the trigger-assigned attempt revisions without returning any row data.
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {number} expected
 */
async function verifyAttemptRevisions(client, baton, expected) {
	const response = await query(
		client,
		baton,
		'SELECT revision FROM attempts ORDER BY revision'
	);
	baton = response.baton;
	if (response.rows.length !== expected) {
		throw new MigrationError('remote-verification-failed', 'Attempt revision count does not match.');
	}
	for (let index = 0; index < response.rows.length; index += 1) {
		if (Number(response.rows[index].revision) !== index + 1) {
			throw new MigrationError('remote-verification-failed', 'Attempt revisions are not contiguous.');
		}
	}
	return baton;
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 * @param {number} expected
 */
async function verifyMonitoringRevision(client, baton, expected) {
	const response = await query(
		client,
		baton,
		`SELECT id, revision FROM ${MONITORING_TABLE} ORDER BY id`
	);
	baton = response.baton;
	if (
		response.rows.length !== 1 ||
		Number(response.rows[0].id) !== 1 ||
		Number(response.rows[0].revision) !== expected
	) {
		throw new MigrationError('remote-verification-failed', 'The monitoring revision counter does not match.');
	}
	return baton;
}

/**
 * @param {HranaClient} client
 * @param {string|null} baton
 */
async function verifyIntegrity(client, baton) {
	const response = await query(client, baton, 'PRAGMA integrity_check');
	baton = response.baton;
	const values = response.rows.map((row) => Object.values(row)[0]);
	if (values.length !== 1 || values[0] !== 'ok') {
		throw new MigrationError('remote-integrity-failed', 'The remote integrity check did not return ok.');
	}
	return baton;
}

/**
 * Attempt an explicit rollback on the same stream. Never throws.
 * @param {HranaClient} client
 * @param {string|null} baton
 */
async function rollback(client, baton) {
	if (!baton) return 'unavailable';
	try {
		const response = await client.pipeline(baton, [
			{ type: 'execute', stmt: { sql: 'ROLLBACK', want_rows: false } }
		]);
		checkStatementResult(response.results[0], 'rollback');
		return 'confirmed';
	} catch {
		return 'failed';
	}
}

/**
 * Close the stream. Never throws. Closing an uncommitted stream also causes the
 * server-side connection to release and roll back its transaction.
 * @param {HranaClient} client
 * @param {string|null} baton
 */
async function closeStream(client, baton) {
	if (!baton) return;
	try {
		await client.pipeline(baton, [{ type: 'close' }]);
	} catch {
		// Best effort. The server eventually expires an abandoned stream.
	}
}

/** @param {Record<string, number>} counts */
function orderedCounts(counts) {
	const ordered = {};
	for (const table of APP_TABLES) ordered[table] = counts[table] ?? 0;
	return ordered;
}

/**
 * Run the guarded remote import.
 *
 * @param {{
 *   plan: ReturnType<typeof transformSnapshot>,
 *   sourceSha256: string,
 *   target: string,
 *   token?: string,
 *   tokenFile?: string,
 *   apply?: boolean,
 *   confirmation?: string | null,
 *   confirmProduction?: string | null,
 *   migrationsDir?: string,
 *   transport?: Function,
 *   batchSize?: number,
 *   timeoutMs?: number,
 *   allowLoopbackTestEndpoint?: boolean,
 *   importedAt?: string
 * }} options
 */
export async function runRemoteImport(options) {
	const target = resolveRemoteTarget(options.target, {
		allowLoopbackTestEndpoint: options.allowLoopbackTestEndpoint
	});

	if (target.production && options.confirmProduction !== target.host) {
		throw new MigrationError(
			'remote-production-confirmation-required',
			'This target looks like a production host. Pass --confirm-production with the exact host name.'
		);
	}
	if (options.apply === true && options.confirmation !== REMOTE_APPLY_CONFIRMATION) {
		throw new MigrationError(
			'remote-confirmation-required',
			`Refusing to write without --confirm ${REMOTE_APPLY_CONFIRMATION}.`
		);
	}
	if (options.plan.errors.length > 0) {
		throw new MigrationError(
			'plan-has-errors',
			'Refusing to contact a remote database for a plan that contains validation errors.'
		);
	}
	if (!HASH_PATTERN.test(options.sourceSha256 ?? '')) {
		throw new MigrationError('remote-source-hash', 'A lowercase SHA-256 for the source snapshot is required.');
	}

	let token = options.token;
	if (!token && options.tokenFile) token = await readTokenFile(options.tokenFile);
	if (typeof token !== 'string' || !TOKEN_PATTERN.test(token)) {
		throw new MigrationError('remote-token-invalid', 'A valid database token is required.');
	}

	const transport = options.transport ?? globalThis.fetch;
	if (typeof transport !== 'function') {
		throw new MigrationError('remote-transport-unavailable', 'No HTTP transport is available.');
	}

	const batchSize = options.batchSize ?? 100;
	if (!Number.isSafeInteger(batchSize) || batchSize < 1 || batchSize > 1000) {
		throw new MigrationError('usage', 'Batch size must be between 1 and 1000.');
	}
	const timeoutMs = options.timeoutMs ?? 20000;
	const migrationsDir = options.migrationsDir ?? 'backend/migrations';

	const bundle = buildSqlBundle(options.plan);
	const totalRows = APP_TABLES.reduce((total, table) => total + (bundle.counts[table] ?? 0), 0);
	if (totalRows === 0) {
		throw new MigrationError(
			'plan-empty',
			'The plan contains no application rows. An empty import is not allowed.'
		);
	}
	const spec = buildInsertSpec(options.plan);
	const rowDigest = digestPlan(spec);
	const expectedSchema = await buildExpectedSchema(migrationsDir);
	const identity = {
		sourceSha256: options.sourceSha256,
		dataSha256: bundle.sha256,
		rowDigest,
		counts: orderedCounts(bundle.counts)
	};

	const client = new HranaClient({
		baseUrl: target.baseUrl,
		token,
		transport,
		timeoutMs
	});

	let baton = null;
	let inTransaction = false;
	let commitAttempted = false;
	let committed = false;
	let rollbackState = 'not-needed';
	let idempotency = 'fresh';
	let verifiedCounts = null;

	try {
		const begin = await client.pipeline(null, [
			{ type: 'execute', stmt: { sql: 'BEGIN IMMEDIATE', want_rows: false } }
		]);
		baton = begin.baton;
		checkStatementResult(begin.results[0], 'begin');
		inTransaction = true;

		const state = await inspectTarget(client, baton, expectedSchema, { allowLedger: true });
		baton = state.baton;
		const verdict = classifyTarget(state, identity);
		if (verdict.kind === 'blocked') {
			throw new MigrationError(
				'remote-target-blocked',
				`The remote target failed preflight: ${summarizeIssues(verdict.issues)}.`,
				{ details: { issues: verdict.issues.map((issue) => issue.code) } }
			);
		}

		if (verdict.kind === 'already-applied') {
			idempotency = 'already-applied';
			const readback = await readBackDigest(client, baton, spec);
			baton = readback.baton;
			if (readback.digest !== rowDigest) {
				throw new MigrationError(
					'remote-verification-failed',
					'The completed import ledger matches but the stored rows do not.'
				);
			}
			rollbackState = await rollback(client, baton);
			inTransaction = false;
			await closeStream(client, baton);
			return buildRemoteReport({
				mode: options.apply === true ? 'apply' : 'dry-run',
				target,
				identity,
				idempotency,
				committed: false,
				rollbackState,
				verifiedCounts: state.counts,
				integrity: 'not-run'
			});
		}

		if (options.apply !== true) {
			rollbackState = await rollback(client, baton);
			inTransaction = false;
			await closeStream(client, baton);
			return buildRemoteReport({
				mode: 'dry-run',
				target,
				identity,
				idempotency,
				committed: false,
				rollbackState,
				verifiedCounts: state.counts,
				integrity: 'not-run'
			});
		}

		const inserted = await insertRows(client, baton, spec, batchSize);
		baton = inserted.baton;

		const counts = await readCounts(client, baton, identity.counts);
		baton = counts.baton;
		verifiedCounts = counts.counts;

		const readback = await readBackDigest(client, baton, spec);
		baton = readback.baton;
		if (readback.digest !== rowDigest) {
			throw new MigrationError('remote-verification-failed', 'The stored rows did not match the plan digest.');
		}

		baton = await verifyAttemptRevisions(client, baton, identity.counts.attempts);
		baton = await verifyMonitoringRevision(client, baton, identity.counts.attempts);
		baton = await verifyIntegrity(client, baton);

		const importedAt = options.importedAt ?? new Date().toISOString();
		baton = await writeLedger(
			client,
			baton,
			identity.sourceSha256,
			identity.dataSha256,
			identity.rowDigest,
			identity.counts,
			importedAt
		);

		commitAttempted = true;
		let commit;
		try {
			commit = await client.pipeline(baton, [
				{ type: 'execute', stmt: { sql: 'COMMIT', want_rows: false } }
			]);
		} catch (error) {
			throw new MigrationError(
				'remote-commit-uncertain',
				'The COMMIT outcome is unknown. Rerun the same command; the import ledger makes verification safe.',
				{ cause: error }
			);
		}
		baton = commit.baton;
		checkStatementResult(commit.results[0], 'commit');
		committed = true;
		inTransaction = false;

		// Post-commit read-only verification. A failure here is a blocker: the
		// data is already durable and must not be deleted automatically.
		const post = await inspectTarget(client, baton, expectedSchema, { allowLedger: true });
		baton = post.baton;
		const postVerdict = classifyTarget(post, identity);
		if (postVerdict.kind !== 'already-applied') {
			throw new MigrationError(
				'remote-post-commit-verification-failed',
				'The import committed but post-commit verification did not confirm it. Do not rerun; inspect the database.'
			);
		}
		const postCounts = await readCounts(client, baton, identity.counts);
		baton = postCounts.baton;
		const postReadback = await readBackDigest(client, baton, spec);
		baton = postReadback.baton;
		if (postReadback.digest !== rowDigest) {
			throw new MigrationError(
				'remote-post-commit-verification-failed',
				'The import committed but the stored row digest changed. Inspect the database.'
			);
		}

		await closeStream(client, baton);
		return buildRemoteReport({
			mode: 'apply',
			target,
			identity,
			idempotency,
			committed: true,
			rollbackState: 'not-needed',
			verifiedCounts: postCounts.counts,
			integrity: 'ok'
		});
	} catch (error) {
		if (inTransaction) {
			rollbackState = await rollback(client, baton);
			inTransaction = false;
		}
		await closeStream(client, baton);
		if (commitAttempted && !committed && error instanceof MigrationError && error.code !== 'remote-commit-uncertain') {
			throw new MigrationError(
				'remote-commit-uncertain',
				'The COMMIT outcome is unknown. Rerun the same command; the import ledger makes verification safe.',
				{ cause: error }
			);
		}
		if (error instanceof MigrationError) {
			error.details = { ...error.details, rollback: rollbackState, committed };
		}
		throw error;
	}
}

/**
 * @param {{code: string, tables?: string[]}[]} issues
 */
function summarizeIssues(issues) {
	return issues
		.map((issue) => (issue.tables ? `${issue.code} (${issue.tables.join(', ')})` : issue.code))
		.join('; ');
}

/**
 * Build the redacted report. It contains no row values, identifiers, tokens, or
 * source paths.
 */
function buildRemoteReport(input) {
	return {
		tool: {
			name: 'scripts/migrate-firestore/remote-apply',
			version: REMOTE_APPLY_VERSION,
			toolVersion: TOOL_VERSION,
			networkAccess: true
		},
		mode: input.mode,
		target: {
			host: input.target.host,
			production: input.target.production,
			transport: 'https'
		},
		source: {
			sha256: input.identity.sourceSha256,
			dataSha256: input.identity.dataSha256,
			rowDigest: input.identity.rowDigest
		},
		counts: {
			planned: input.identity.counts,
			verified: orderedCounts(input.verifiedCounts ?? {}),
			required: input.identity.counts
		},
		idempotency: { status: input.idempotency },
		apply: {
			committed: input.committed,
			rollback: input.rollbackState,
			integrity: input.integrity
		}
	};
}

/**
 * @param {string[]} [argv]
 * @returns {Promise<number>}
 */
export async function main(argv = process.argv.slice(2)) {
	let options;
	try {
		options = parseRemoteApplyArgs(argv);
	} catch (error) {
		console.error(`${errorMessage(error)}\n\n${USAGE}`);
		return 2;
	}
	if (options.help) {
		console.log(USAGE);
		return 0;
	}
	if (!options.input || !options.target || !options.tokenFile) {
		console.error(`--input, --target, and --token-file are required.\n\n${USAGE}`);
		return 2;
	}
	if (options.apply && !options.confirm) {
		console.error(`Apply requires --confirm ${REMOTE_APPLY_CONFIRMATION}.`);
		return 2;
	}
	if (!options.apply && options.confirm) {
		console.error('--confirm is only valid with --apply.');
		return 2;
	}

	let target;
	try {
		target = resolveRemoteTarget(options.target);
		if (target.production && options.confirmProduction !== target.host) {
			throw new MigrationError(
				'remote-production-confirmation-required',
				'This target looks like a production host. Pass --confirm-production with the exact host name.'
			);
		}
	} catch (error) {
		console.error(`Remote apply refused [${error.code}]: ${error.message}`);
		return error.code === 'usage' ? 2 : 3;
	}

	try {
		const snapshot = await loadSnapshot(resolve(options.input));
		const plan = transformSnapshot(snapshot, {
			allowDroppedFields: options.allowDroppedFields,
			fillMissingTimestamps: options.fillMissingTimestamps,
			strictRelationships: options.strictRelationships
		});
		if (plan.errors.length > 0) {
			if (!options.quiet) {
				console.error(`Plan validation failed (${plan.errors.length} blocker(s)).`);
				for (const issue of plan.errors.slice(0, 50)) {
					console.error(`  [${issue.code}] ${issue.path}: ${issue.message}`);
				}
				if (plan.errors.length > 50) {
					console.error(`  ... ${plan.errors.length - 50} more`);
				}
			}
			return 1;
		}

		const token = await readTokenFile(options.tokenFile);
		const report = await runRemoteImport({
			plan,
			sourceSha256: snapshot.sha256,
			target: options.target,
			token,
			apply: options.apply,
			confirmation: options.confirm,
			confirmProduction: options.confirmProduction,
			migrationsDir: resolve(options.migrations)
		});

		if (options.json) {
			console.log(JSON.stringify(report, null, 2));
		} else if (options.quiet) {
			console.log(
				report.mode === 'apply' && !report.apply.committed
					? `Remote import ${report.idempotency.status}.`
					: `Remote import ${report.mode}: ${report.apply.committed ? 'committed' : 'dry run'}; counts verified.`
			);
		} else {
			printSummary(report);
		}
		return 0;
	} catch (error) {
		if (error instanceof MigrationError) {
			console.error(`Remote apply failed [${error.code}]: ${error.message}`);
			if (error.details?.table) console.error(`Table: ${error.details.table}`);
			if (error.details?.issues) console.error(`Issues: ${error.details.issues.join(', ')}`);
			if (error.details?.committed === true) console.error('State: the import may already be committed.');
			return error.code === 'plan-has-errors' ? 1 : 3;
		}
		console.error(`Remote apply failed: ${errorMessage(error)}`);
		return 3;
	}
}

/** @param {ReturnType<typeof buildRemoteReport>} report */
function printSummary(report) {
	const counts = report.counts;
	console.log(`ExamShield guarded remote import (${report.mode})`);
	console.log(`Target host: ${report.target.host}${report.target.production ? ' (production)' : ''}`);
	console.log(`Source sha256: ${report.source.sha256}`);
	console.log(`Data sha256: ${report.source.dataSha256}`);
	console.log(
		`Rows required: accounts=${counts.required.accounts}, exams=${counts.required.exams}, attempts=${counts.required.attempts}, logs=${counts.required.logs}, settings=${counts.required.settings}`
	);
	console.log(
		`Rows verified: accounts=${counts.verified.accounts}, exams=${counts.verified.exams}, attempts=${counts.verified.attempts}, logs=${counts.verified.logs}, settings=${counts.verified.settings}`
	);
	console.log(`Idempotency: ${report.idempotency.status}`);
	console.log(
		`Apply: committed=${report.apply.committed}, rollback=${report.apply.rollback}, integrity=${report.apply.integrity}`
	);
	console.log(
		report.mode === 'apply' && report.apply.committed
			? 'Result: import committed and verified.'
			: report.idempotency.status === 'already-applied'
				? 'Result: this exact import was already committed and verified.'
				: 'Result: dry run verified. No rows were written.'
	);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
	main().then((code) => {
		process.exitCode = code;
	});
}
