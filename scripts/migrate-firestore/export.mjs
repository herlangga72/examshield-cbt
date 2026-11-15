#!/usr/bin/env node
/**
 * Audited read-only Firestore REST snapshot exporter.
 *
 * Produces a JSON snapshot compatible with
 * `scripts/migrate-firestore/migrate.mjs`. The exporter:
 *
 *  - talks only to the documented Firestore REST v1 endpoint;
 *  - pages every documented collection;
 *  - supports either a final write-freeze export or a read-only point-in-time
 *    rehearsal pinned to an explicit Firestore `readTime`;
 *  - rejects unknown root collections and any subcollection so data is never
 *    dropped silently;
 *  - preserves Firestore REST typed values and timestamp strings verbatim;
 *  - writes a brand-new owner-only file atomically and never overwrites;
 *  - never logs access tokens, document ids, or document field values.
 *
 * Tests inject a synthetic fetch implementation. The CLI has no endpoint or
 * network override and does not read `.env` files or ambient credentials.
 */

import { createHash, randomBytes } from 'node:crypto';
import { open, link, lstat, readFile, stat, unlink } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import {
	DOCUMENT_COLLECTIONS,
	SETTINGS_COLLECTION,
	SETTINGS_DOCUMENT_ID,
	TOOL_VERSION
} from './lib/constants.mjs';
import { MigrationError, errorMessage } from './lib/errors.mjs';

export const EXPORTER_VERSION = '1.1.0';

/** Exact confirmation phrase required before any network request. */
export const EXPORT_CONFIRMATION = 'WRITES_FROZEN';

/** Collections the migration tooling understands, in deterministic order. */
export const EXPORT_COLLECTIONS = Object.freeze([...DOCUMENT_COLLECTIONS, SETTINGS_COLLECTION]);

/** Firestore REST maximum page size for document and collection-id listings. */
export const PAGE_SIZE = 300;

/**
 * Conservative upper bound for a rehearsal `readTime`.
 *
 * Google Firestore documents that `documents.list` and
 * `listCollectionIds` accept a `readTime` within the past hour. Operators and
 * the service may disagree slightly on the current time, and the export itself
 * takes time, so this tool accepts at most 45 minutes instead of the full hour.
 */
export const REHEARSAL_READ_TIME_MAX_AGE_MS = 45 * 60 * 1000;

const DEFAULT_ENDPOINT = 'https://firestore.googleapis.com/v1';
const PROJECT_ID_PATTERN = /^[a-z][a-z0-9-]{4,28}[a-z0-9]$/;
const DATABASE_ID_PATTERN = /^[a-z][a-z0-9-]{2,62}$/;
const TOKEN_PATTERN = /^[\x21-\x7e]{16,16384}$/;
const RETRYABLE_STATUS = new Set([408, 429, 500, 502, 503, 504]);
const READ_TIME_PATTERN =
	/^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,6}))?Z$/;
const USAGE_ERROR_CODES = new Set([
	'usage',
	'read-time-invalid',
	'read-time-required',
	'read-time-expired',
	'read-time-future',
	'read-time-not-allowed',
	'rehearsal-confirmation-conflict'
]);

const USAGE = `ExamShield read-only Firestore snapshot exporter (v${EXPORTER_VERSION})

Usage (final write-freeze export):
  node scripts/migrate-firestore/export.mjs \\
    --project <project-id> \\
    --database <database-id> \\
    --access-token-file <owner-only-file> \\
    --confirm-freeze ${EXPORT_CONFIRMATION} \\
    --out <new-snapshot.json>

Usage (read-only point-in-time rehearsal, no write freeze):
  node scripts/migrate-firestore/export.mjs \\
    --project <project-id> \\
    --database <database-id> \\
    --access-token-file <owner-only-file> \\
    --rehearsal \\
    --read-time 2026-11-16T05:00:00.000000Z \\
    --out <new-snapshot.json>

Required:
  --project <id>            Explicit Google Cloud project id.
  --database <id>           Explicit Firestore database id, for example
                            (default).
  --access-token-file <p>   File containing a short-lived OAuth access token.
                            Must be a regular file, mode 0600/0400, and must
                            not be a .env file or a symlink.
  --out <new-file>          New snapshot path. Existing paths are refused.

Mode (choose exactly one):
  --confirm-freeze ${EXPORT_CONFIRMATION}
                            Final cutover. Attest that application writes are
                            frozen for the whole export window. Rejected with
                            --rehearsal.
  --rehearsal               Read a point-in-time snapshot without a write
                            freeze. Requires --read-time and rejects
                            --confirm-freeze.
  --read-time <timestamp>   Exact UTC Firestore read time for --rehearsal, with
                            microsecond precision and a trailing Z, for example
                            2026-11-16T05:00:00.000000Z. Must be no more than
                            ${REHEARSAL_READ_TIME_MAX_AGE_MS / 60_000} minutes old and not in the future.
                            The identical value is sent to every listing and
                            subcollection audit request.

Options:
  --json                    Print a redacted JSON summary.
  --quiet                   Print only the output path.
  --help                    Show this help.

Safety:
  * Read-only: only documents.list and documents:listCollectionIds are called.
  * Least privilege: use a service account with roles/datastore.viewer.
  * Rehearsal mode is not a write freeze and must not be used for cutover.
  * Unknown root collections and any subcollection abort the export.
  * Document ids, field values, tokens, and response bodies are never logged.
  * The snapshot is written atomically with mode 0600 and never overwritten.
  * The exporter never reads .env, ambient credentials, or a service-account
    key file, and the CLI cannot be pointed at another endpoint.

Exit codes: 0 success, 1 integrity or HTTP failure, 2 usage error, 3 I/O failure.
`;

/**
 * @param {string[]} argv
 */
export function parseExportArgs(argv) {
	const options = {
		projectId: null,
		databaseId: null,
		outPath: null,
		accessTokenFile: null,
		confirmFreeze: null,
		rehearsal: false,
		readTime: null,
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
			case '--project':
				options.projectId = next();
				break;
			case '--database':
				options.databaseId = next();
				break;
			case '--out':
				options.outPath = next();
				break;
			case '--access-token-file':
				options.accessTokenFile = next();
				break;
			case '--confirm-freeze':
				options.confirmFreeze = next();
				break;
			case '--rehearsal':
				options.rehearsal = true;
				break;
			case '--read-time':
				options.readTime = next();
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
 * Validate and canonicalise an explicit Firestore `readTime`.
 *
 * Firestore timestamps have microsecond precision, so the accepted input is a
 * UTC RFC 3339 string with an optional 1-6 digit fraction and a trailing `Z`.
 * The canonical output always carries exactly six fractional digits, which
 * makes every request use the same byte-identical value.
 *
 * @param {string} value
 * @param {Date} now
 * @returns {{ value: string, epochMs: number, ageMs: number }}
 */
export function normaliseRehearsalReadTime(value, now) {
	if (typeof value !== 'string' || value === '' || value.trim() !== value) {
		throw new MigrationError(
			'read-time-invalid',
			'--read-time must be one UTC timestamp such as 2026-11-16T05:00:00.000000Z.'
		);
	}
	const match = READ_TIME_PATTERN.exec(value);
	if (!match) {
		throw new MigrationError(
			'read-time-invalid',
			'--read-time must be UTC RFC 3339 with a trailing Z and at most six fractional digits.'
		);
	}
	const [, year, month, day, hour, minute, second, fraction = ''] = match;
	const yearNumber = Number(year);
	const monthNumber = Number(month);
	const dayNumber = Number(day);
	const hourNumber = Number(hour);
	const minuteNumber = Number(minute);
	const secondNumber = Number(second);
	if (
		monthNumber < 1 ||
		monthNumber > 12 ||
		dayNumber < 1 ||
		dayNumber > 31 ||
		hourNumber > 23 ||
		minuteNumber > 59 ||
		secondNumber > 59
	) {
		throw new MigrationError('read-time-invalid', '--read-time is not a real calendar timestamp.');
	}

	const micros = fraction.padEnd(6, '0');
	const wholeSecondMs = Date.UTC(
		yearNumber,
		monthNumber - 1,
		dayNumber,
		hourNumber,
		minuteNumber,
		secondNumber
	);
	const calendar = new Date(wholeSecondMs);
	if (
		calendar.getUTCFullYear() !== yearNumber ||
		calendar.getUTCMonth() !== monthNumber - 1 ||
		calendar.getUTCDate() !== dayNumber ||
		calendar.getUTCHours() !== hourNumber ||
		calendar.getUTCMinutes() !== minuteNumber ||
		calendar.getUTCSeconds() !== secondNumber
	) {
		throw new MigrationError('read-time-invalid', '--read-time is not a real calendar timestamp.');
	}

	const readTimeMicros = BigInt(wholeSecondMs) * 1000n + BigInt(micros);
	const nowMs = now.getTime();
	if (!Number.isFinite(nowMs)) {
		throw new MigrationError('read-time-invalid', 'The exporter clock is not available.');
	}
	const nowMicros = BigInt(Math.trunc(nowMs)) * 1000n;
	if (readTimeMicros > nowMicros) {
		throw new MigrationError(
			'read-time-future',
			'--read-time must be in the past; a future timestamp cannot be read.'
		);
	}
	const ageMicros = nowMicros - readTimeMicros;
	if (ageMicros > BigInt(REHEARSAL_READ_TIME_MAX_AGE_MS) * 1000n) {
		throw new MigrationError(
			'read-time-expired',
			`--read-time is older than the conservative ${REHEARSAL_READ_TIME_MAX_AGE_MS / 60_000}-minute rehearsal boundary; choose a more recent timestamp.`
		);
	}

	const canonical = `${year}-${month}-${day}T${hour}:${minute}:${second}.${micros}Z`;
	return { value: canonical, ageMs: Number(ageMicros / 1000n) };
}

/**
 * Read a short-lived OAuth access token from a restrictive local file.
 * Only the file's metadata is inspected before reading; the value is never
 * included in errors.
 *
 * @param {string} tokenPath
 * @returns {Promise<string>}
 */
export async function readAccessTokenFile(tokenPath) {
	const resolved = resolve(tokenPath);
	const name = basename(resolved);
	if (/^\.env(?:$|\.)/i.test(name)) {
		throw new MigrationError(
			'access-token-file-invalid',
			'Refusing to read an access token from a .env file.'
		);
	}

	let info;
	try {
		info = await lstat(resolved);
	} catch (error) {
		throw new MigrationError('access-token-file-invalid', 'The access token file cannot be read.', {
			cause: error
		});
	}
	if (info.isSymbolicLink()) {
		throw new MigrationError('access-token-file-invalid', 'The access token file must not be a symlink.');
	}
	if (!info.isFile()) {
		throw new MigrationError('access-token-file-invalid', 'The access token path must be a regular file.');
	}
	if ((info.mode & 0o077) !== 0o000) {
		throw new MigrationError(
			'access-token-file-permissions',
			'The access token file must not be accessible by group or others; run chmod 600.'
		);
	}
	if (info.size > 16_384) {
		throw new MigrationError('access-token-file-invalid', 'The access token file is unexpectedly large.');
	}

	let token;
	try {
		token = (await readFile(resolved, 'utf8')).trim();
	} catch (error) {
		throw new MigrationError('access-token-file-invalid', 'The access token file cannot be read.', {
			cause: error
		});
	}
	if (!TOKEN_PATTERN.test(token)) {
		throw new MigrationError(
			'access-token-file-invalid',
			'The access token file must contain one printable token and no extra lines.'
		);
	}
	return token;
}

/**
 * @param {unknown} value
 * @returns {value is Record<string, unknown>}
 */
function isPlainObject(value) {
	return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

/**
 * @param {string} projectId
 */
function assertProjectId(projectId) {
	if (typeof projectId !== 'string' || !PROJECT_ID_PATTERN.test(projectId)) {
		throw new MigrationError(
			'usage',
			'--project must be an explicit, valid Google Cloud project id.'
		);
	}
}

/**
 * @param {string} databaseId
 */
function assertDatabaseId(databaseId) {
	if (
		typeof databaseId !== 'string' ||
		(databaseId !== '(default)' && !DATABASE_ID_PATTERN.test(databaseId))
	) {
		throw new MigrationError(
			'usage',
			'--database must be an explicit Firestore database id such as (default).'
		);
	}
}

/** @param {string} value */
function assertAccessToken(value) {
	if (typeof value !== 'string' || !TOKEN_PATTERN.test(value)) {
		throw new MigrationError('usage', 'A valid short-lived OAuth access token is required.');
	}
}

/**
 * Reject an existing output path before any network request. The final write
 * still uses an atomic link so a concurrent creator cannot be overwritten.
 *
 * @param {string} outPath
 */
async function assertNewOutputPath(outPath) {
	const resolved = resolve(outPath);
	let info;
	try {
		info = await lstat(resolved);
	} catch (error) {
		if (/** @type {NodeJS.ErrnoException} */ (error).code !== 'ENOENT') {
			throw new MigrationError('output-path-invalid', 'The output path cannot be inspected.', {
				cause: error
			});
		}
	}
	if (info) {
		throw new MigrationError('output-exists', 'The output path already exists; refusing to overwrite it.');
	}

	const parent = dirname(resolved);
	let parentInfo;
	try {
		parentInfo = await stat(parent);
	} catch (error) {
		throw new MigrationError(
			'output-path-invalid',
			'The output directory does not exist or cannot be read.',
			{ cause: error }
		);
	}
	if (!parentInfo.isDirectory()) {
		throw new MigrationError('output-path-invalid', 'The output parent must be a directory.');
	}
	return resolved;
}

/** @param {string} value */
function sanitizeCollectionName(value) {
	return value.replace(/[^A-Za-z0-9._-]/g, '?').slice(0, 64);
}

/** @param {string} value */
function shortRefHash(value) {
	return createHash('sha256').update(value).digest('hex').slice(0, 12);
}

/** @param {number} milliseconds */
function defaultSleep(milliseconds) {
	return new Promise((resolveSleep) => setTimeout(resolveSleep, milliseconds));
}

/**
 * Firestore REST v1 read-only client.
 *
 * @param {{
 *   projectId: string,
 *   databaseId: string,
 *   accessToken: string,
 *   endpoint?: string,
 *   fetchImpl?: typeof fetch,
 *   timeoutMs?: number,
 *   maxRetries?: number,
 *   readTime?: string | null,
 *   sleep?: (milliseconds: number) => Promise<unknown>
 * }} options
 */
export function createFirestoreReadClient(options) {
	const {
		projectId,
		databaseId,
		accessToken,
		endpoint = DEFAULT_ENDPOINT,
		fetchImpl = globalThis.fetch,
		timeoutMs = 30_000,
		maxRetries = 2,
		readTime = null,
		sleep = defaultSleep
	} = options;

	if (typeof fetchImpl !== 'function') {
		throw new MigrationError('transport-invalid', 'A fetch implementation is required.');
	}
	assertProjectId(projectId);
	assertDatabaseId(databaseId);
	assertAccessToken(accessToken);
	if (readTime !== null && typeof readTime !== 'string') {
		throw new MigrationError('transport-invalid', 'The Firestore read time must be a string or null.');
	}
	let endpointUrl;
	try {
		endpointUrl = new URL(endpoint);
	} catch {
		throw new MigrationError('transport-invalid', 'The Firestore endpoint is not a valid URL.');
	}
	if (
		!['https:', 'http:'].includes(endpointUrl.protocol) ||
		endpointUrl.username ||
		endpointUrl.password ||
		endpointUrl.search ||
		endpointUrl.hash
	) {
		throw new MigrationError('transport-invalid', 'The Firestore endpoint must be a plain HTTP(S) origin path.');
	}
	const base = endpoint.replace(/\/+$/, '');
	// Keep these as unencoded Firestore resource paths. `encodeParent` applies
	// URL encoding exactly once, including for `(default)`.
	const rootPath = `projects/${projectId}/databases/${databaseId}/documents`;

	/** @param {string} parentPath */
	function encodeParent(parentPath) {
		return parentPath.split('/').map(encodeURIComponent).join('/');
	}

	/**
	 * @param {string} label
	 * @param {string} method
	 * @param {string} url
	 * @param {Record<string, unknown> | null} body
	 * @returns {Promise<Record<string, unknown>>}
	 */
	async function requestJson(label, method, url, body) {
		for (let attempt = 0; ; attempt += 1) {
			const headers = {
				Authorization: `Bearer ${accessToken}`,
				Accept: 'application/json'
			};
			/** @type {RequestInit} */
			const init = { method, headers, redirect: 'error' };
			if (body) {
				headers['Content-Type'] = 'application/json';
				init.body = JSON.stringify(body);
			}
			if (typeof AbortSignal !== 'undefined' && typeof AbortSignal.timeout === 'function') {
				init.signal = AbortSignal.timeout(timeoutMs);
			}

			let response;
			try {
				response = await fetchImpl(url, init);
			} catch (error) {
				if (attempt < maxRetries) {
					await sleep(250 * 2 ** attempt);
					continue;
				}
				throw new MigrationError(
					'network-error',
					`The Firestore request for ${label} failed before a response was received.`,
					{ cause: error }
				);
			}

			if (response.ok) {
				try {
					const parsed = await response.json();
					if (!isPlainObject(parsed)) {
						throw new Error('response is not a JSON object');
					}
					return parsed;
				} catch (error) {
					throw new MigrationError(
						'invalid-response',
						`The Firestore response for ${label} is not valid JSON.`,
						{ cause: error }
					);
				}
			}

			// Drain without inspecting or logging the body.
			if (typeof response.text === 'function') {
				await response.text().catch(() => undefined);
			}

			if (RETRYABLE_STATUS.has(response.status) && attempt < maxRetries) {
				const retryAfter = Number(response.headers?.get?.('retry-after'));
				const delay = Number.isFinite(retryAfter) && retryAfter > 0
					? Math.min(retryAfter * 1000, 5_000)
					: 250 * 2 ** attempt;
				await sleep(delay);
				continue;
			}

			throw new MigrationError(
				'http-error',
				`The Firestore request for ${label} failed with HTTP ${response.status}.`,
				{ details: { status: response.status } }
			);
		}
	}

	/**
	 * @param {string} parentPath unencoded Firestore resource path
	 * @returns {Promise<string[]>}
	 */
	async function listCollectionIds(parentPath) {
		const encodedParent = encodeParent(parentPath);
		const url = `${base}/${encodedParent}:listCollectionIds`;
		/** @type {string[]} */
		const collectionIds = [];
		const seenTokens = new Set();
		let pageToken = null;

		for (let page = 0; ; page += 1) {
			if (page >= 10_000) {
				throw new MigrationError('pagination-limit', 'The collection-id listing exceeded the page limit.');
			}
			const body = await requestJson('collection-id listing', 'POST', url, {
				pageSize: PAGE_SIZE,
				...(readTime ? { readTime } : {}),
				...(pageToken ? { pageToken } : {})
			});
			const pageIds = body.collectionIds ?? [];
			if (!Array.isArray(pageIds) || pageIds.some((id) => typeof id !== 'string' || id === '')) {
				throw new MigrationError(
					'invalid-response',
					'The collection-id response contains an invalid collection list.'
				);
			}
			collectionIds.push(...pageIds);

			const next = body.nextPageToken;
			if (next === undefined || next === null || next === '') break;
			if (typeof next !== 'string') {
				throw new MigrationError(
					'invalid-response',
					'The collection-id response has an invalid page token.'
				);
			}
			if (seenTokens.has(next)) {
				throw new MigrationError('pagination-loop', 'The collection-id listing repeated a page token.');
			}
			seenTokens.add(next);
			pageToken = next;
		}

		return [...new Set(collectionIds)];
	}

	/**
	 * @param {string} collection
	 * @returns {Promise<Record<string, unknown>[]>}
	 */
	async function listDocuments(collection) {
		const encodedRoot = encodeParent(rootPath);
		const url = `${base}/${encodedRoot}/${encodeURIComponent(collection)}`;
		/** @type {Record<string, unknown>[]} */
		const documents = [];
		const seenTokens = new Set();
		let pageToken = null;

		for (let page = 0; ; page += 1) {
			if (page >= 10_000) {
				throw new MigrationError('pagination-limit', `The ${collection} listing exceeded the page limit.`);
			}
			const requestUrl = new URL(url);
			requestUrl.searchParams.set('pageSize', String(PAGE_SIZE));
			if (readTime) requestUrl.searchParams.set('readTime', readTime);
			if (pageToken) requestUrl.searchParams.set('pageToken', pageToken);

			const body = await requestJson(collection, 'GET', requestUrl.toString(), null);
			const pageDocuments = body.documents ?? [];
			if (!Array.isArray(pageDocuments) || pageDocuments.some((doc) => !isPlainObject(doc))) {
				throw new MigrationError(
					'invalid-response',
					`The ${collection} response contains an invalid document list.`
				);
			}
			for (const document of pageDocuments) {
				documents.push(/** @type {Record<string, unknown>} */ (document));
			}

			const next = body.nextPageToken;
			if (next === undefined || next === null || next === '') break;
			if (typeof next !== 'string') {
				throw new MigrationError(
					'invalid-response',
					`The ${collection} response has an invalid page token.`
				);
			}
			if (seenTokens.has(next)) {
				throw new MigrationError('pagination-loop', `The ${collection} listing repeated a page token.`);
			}
			seenTokens.add(next);
			pageToken = next;
		}

		return documents;
	}

	return {
		rootPath,
		listCollectionIds,
		listDocuments
	};
}

/**
 * Validate and normalise one Firestore REST document while preserving typed
 * values and timestamp strings byte-for-byte.
 *
 * @param {Record<string, unknown>} raw
 * @param {string} collection
 * @param {string} projectId
 * @param {string} databaseId
 */
function normaliseRestDocument(raw, collection, projectId, databaseId) {
	const name = raw.name;
	if (typeof name !== 'string' || name === '') {
		throw new MigrationError('invalid-document', `A ${collection} document has no REST name.`);
	}
	const expectedPrefix = `projects/${projectId}/databases/${databaseId}/documents/${collection}/`;
	if (!name.startsWith(expectedPrefix)) {
		throw new MigrationError(
			'document-path-mismatch',
			`A ${collection} document path does not match the requested project, database, and collection.`
		);
	}
	const documentId = name.slice(expectedPrefix.length);
	if (documentId === '' || documentId.includes('/')) {
		throw new MigrationError(
			'subcollection-detected',
			`A ${collection} document path contains an unexpected nested path; subcollections are not exported.`
		);
	}

	const fields = raw.fields === undefined ? {} : raw.fields;
	if (!isPlainObject(fields)) {
		throw new MigrationError('invalid-document', `A ${collection} document has an invalid fields map.`);
	}
	for (const key of ['createTime', 'updateTime']) {
		if (raw[key] !== undefined && typeof raw[key] !== 'string') {
			throw new MigrationError('invalid-document', `A ${collection} document has an invalid ${key}.`);
		}
	}

	/** @type {Record<string, unknown>} */
	const document = { name, fields };
	if (raw.createTime !== undefined) document.createTime = raw.createTime;
	if (raw.updateTime !== undefined) document.updateTime = raw.updateTime;
	return document;
}

/**
 * Run an async mapper with bounded concurrency.
 *
 * @template T
 * @param {T[]} items
 * @param {number} limit
 * @param {(item: T) => Promise<void>} worker
 */
async function mapWithConcurrency(items, limit, worker) {
	let nextIndex = 0;
	const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
		for (;;) {
			const index = nextIndex;
			nextIndex += 1;
			if (index >= items.length) return;
			await worker(items[index]);
		}
	});
	await Promise.all(workers);
}

/**
 * Write a JSON snapshot atomically into a brand-new file with mode 0600.
 *
 * @param {string} outPath absolute or relative new path
 * @param {Record<string, unknown>} snapshot
 * @returns {Promise<{ path: string, sha256: string, bytes: number }>}
 */
export async function writeSnapshotAtomic(outPath, snapshot) {
	const resolved = resolve(outPath);
	const text = `${JSON.stringify(snapshot, null, 2)}\n`;
	const bytes = Buffer.byteLength(text, 'utf8');
	const sha256 = createHash('sha256').update(text).digest('hex');

	await assertNewOutputPath(resolved);

	const tempPath = join(
		dirname(resolved),
		`.${basename(resolved)}.tmp-${process.pid}-${randomBytes(8).toString('hex')}`
	);
	let handle;
	try {
		handle = await open(tempPath, 'wx', 0o600);
		await handle.writeFile(text, 'utf8');
		await handle.sync();
		await handle.close();
		handle = undefined;
	} catch (error) {
		if (handle) await handle.close().catch(() => undefined);
		await unlink(tempPath).catch(() => undefined);
		throw new MigrationError('output-write-failed', 'The snapshot temp file could not be written.', {
			cause: error
		});
	}

	try {
		// link() is atomic and fails with EEXIST, so an output created after the
		// pre-check is never overwritten.
		await link(tempPath, resolved);
	} catch (error) {
		await unlink(tempPath).catch(() => undefined);
		if (/** @type {NodeJS.ErrnoException} */ (error).code === 'EEXIST') {
			throw new MigrationError('output-exists', 'The output path already exists; refusing to overwrite it.');
		}
		throw new MigrationError('output-write-failed', 'The snapshot could not be committed atomically.', {
			cause: error
		});
	}
	await unlink(tempPath).catch(() => undefined);

	return { path: resolved, sha256, bytes };
}

/**
 * Export every documented collection to a compatible snapshot.
 *
 * @param {{
 *   projectId: string,
 *   databaseId: string,
 *   outPath: string,
 *   accessToken: string,
 *   confirmation?: string | null,
 *   rehearsal?: boolean,
 *   readTime?: string | null,
 *   endpoint?: string,
 *   fetchImpl?: typeof fetch,
 *   timeoutMs?: number,
 *   maxRetries?: number,
 *   subcollectionConcurrency?: number,
 *   sleep?: (milliseconds: number) => Promise<unknown>,
 *   now?: () => Date
 * }} options
 */
export async function exportSnapshot(options) {
	const {
		projectId,
		databaseId,
		outPath,
		accessToken,
		confirmation,
		rehearsal = false,
		readTime = null,
		endpoint,
		fetchImpl,
		timeoutMs,
		maxRetries,
		subcollectionConcurrency = 8,
		sleep,
		now = () => new Date()
	} = options;

	assertProjectId(projectId);
	assertDatabaseId(databaseId);
	assertAccessToken(accessToken);
	const startedAt = now();

	/** @type {{ value: string, ageMs: number } | null} */
	let rehearsalReadTime = null;
	if (rehearsal) {
		if (!readTime) {
			throw new MigrationError(
				'read-time-required',
				'--rehearsal requires an explicit --read-time timestamp.'
			);
		}
		if (confirmation !== null && confirmation !== undefined) {
			throw new MigrationError(
				'rehearsal-confirmation-conflict',
				'--rehearsal must not be combined with --confirm-freeze; rehearsal is not a write freeze.'
			);
		}
		rehearsalReadTime = normaliseRehearsalReadTime(readTime, startedAt);
	} else {
		if (readTime !== null && readTime !== undefined) {
			throw new MigrationError(
				'read-time-not-allowed',
				'--read-time is only valid with --rehearsal; the final cutover export requires a write freeze.'
			);
		}
		if (confirmation !== EXPORT_CONFIRMATION) {
			throw new MigrationError(
				'write-freeze-not-confirmed',
				`Writes must be frozen for the export window; pass --confirm-freeze ${EXPORT_CONFIRMATION}.`
			);
		}
	}
	const resolvedOut = await assertNewOutputPath(outPath);

	const client = createFirestoreReadClient({
		projectId,
		databaseId,
		accessToken,
		endpoint,
		fetchImpl,
		timeoutMs,
		maxRetries,
		readTime: rehearsalReadTime?.value ?? null,
		sleep
	});

	// 1. Audit the root collection list before reading any application data.
	const rootCollections = await client.listCollectionIds(client.rootPath);
	const unknownCollections = rootCollections.filter(
		(collection) => !EXPORT_COLLECTIONS.includes(collection)
	);
	if (unknownCollections.length > 0) {
		throw new MigrationError(
			'unknown-collection',
			`Undocumented root collection(s) found: ${unknownCollections
				.slice(0, 10)
				.map(sanitizeCollectionName)
				.join(', ')}. Export aborted to prevent silent data loss.`
		);
	}

	// 2. Page every documented collection. Missing/empty collections are fine;
	// the report records their exact counts.
	/** @type {Record<string, Record<string, unknown>[]>} */
	const collections = {};
	/** @type {Record<string, number>} */
	const counts = {};
	/** @type {{ collection: string, document: Record<string, unknown>, refHash: string }[]} */
	const collectedRefs = [];

	for (const collection of EXPORT_COLLECTIONS) {
		const rawDocuments = await client.listDocuments(collection);
		/** @type {Record<string, unknown>[]} */
		const documents = [];
		const seenNames = new Set();

		for (const raw of rawDocuments) {
			const document = normaliseRestDocument(raw, collection, projectId, databaseId);
			const name = /** @type {string} */ (document.name);
			if (seenNames.has(name)) {
				throw new MigrationError(
					'duplicate-document',
					`The ${collection} collection returned the same document more than once.`
				);
			}
			seenNames.add(name);
			if (collection === SETTINGS_COLLECTION) {
				const prefix = `projects/${projectId}/databases/${databaseId}/documents/${SETTINGS_COLLECTION}/`;
				const id = name.slice(prefix.length);
				if (id !== SETTINGS_DOCUMENT_ID) {
					throw new MigrationError(
						'unexpected-settings-document',
						`The settings collection must contain only the "${SETTINGS_DOCUMENT_ID}" document.`
					);
				}
			}
			documents.push(document);
			collectedRefs.push({ collection, document, refHash: shortRefHash(name) });
		}
		collections[collection] = documents;
		counts[collection] = documents.length;
	}

	// 3. Audit every document for subcollections. Firestore document listings
	// omit subcollections, so skipping this call would silently lose data.
	await mapWithConcurrency(collectedRefs, subcollectionConcurrency || 1, async (entry) => {
		const subcollections = await client.listCollectionIds(
			/** @type {string} */ (entry.document.name)
		);
		if (subcollections.length > 0) {
			throw new MigrationError(
				'subcollection-detected',
				`A document in ${entry.collection} (ref sha256=${entry.refHash}) has ${subcollections.length} subcollection(s); subcollections are not exported.`
			);
		}
	});

	const completedAt = now();
	const totalDocuments = EXPORT_COLLECTIONS.reduce(
		(sum, collection) => sum + (counts[collection] ?? 0),
		0
	);

	const snapshot = {
		formatVersion: 1,
		exportedAt: completedAt.toISOString(),
		projectId,
		metadata: {
			exporter: 'examshield-firestore-readonly-exporter',
			exporterVersion: EXPORTER_VERSION,
			migrationToolVersion: TOOL_VERSION,
			source: 'firestore-rest-v1',
			databaseId,
			startedAt: startedAt.toISOString(),
			completedAt: completedAt.toISOString(),
			snapshotMode: rehearsalReadTime ? 'rehearsal-point-in-time' : 'write-freeze',
			writeFreezeConfirmed: rehearsalReadTime ? false : true,
			consistency: rehearsalReadTime
				? 'point-in-time-readTime'
				: 'collection-queries-not-transactional',
			readTime: rehearsalReadTime ? rehearsalReadTime.value : null,
			readTimeAgeMs: rehearsalReadTime ? rehearsalReadTime.ageMs : null,
			collectionsPresent: [...rootCollections].sort(),
			collectionsExported: [...EXPORT_COLLECTIONS],
			subcollectionAudit: 'complete',
			counts,
			totalDocuments
		},
		collections: Object.fromEntries(
			EXPORT_COLLECTIONS.map((collection) => [collection, collections[collection]])
		)
	};

	const written = await writeSnapshotAtomic(resolvedOut, snapshot);

	return {
		path: written.path,
		sha256: written.sha256,
		bytes: written.bytes,
		projectId,
		databaseId,
		exportedAt: snapshot.exportedAt,
		counts,
		totalDocuments,
		startedAt: snapshot.metadata.startedAt,
		completedAt: snapshot.metadata.completedAt,
		snapshotMode: snapshot.metadata.snapshotMode,
		readTime: snapshot.metadata.readTime
	};
}

/**
 * Render a redacted operator summary. Never includes tokens, document ids, or
 * field values.
 *
 * @param {Awaited<ReturnType<typeof exportSnapshot>>} result
 */
export function formatExportSummary(result) {
	const countText = EXPORT_COLLECTIONS.map(
		(collection) => `${collection}=${result.counts[collection] ?? 0}`
	).join(', ');
	return [
		`Firestore read-only snapshot export complete (${result.snapshotMode})`,
		`Project: ${result.projectId}`,
		`Database: ${result.databaseId}`,
		`Documents: ${result.totalDocuments} (${countText})`,
		`Output: ${result.path}`,
		`SHA-256: ${result.sha256}`,
		`Size: ${result.bytes} bytes`,
		result.readTime
			? `Point-in-time readTime: ${result.readTime} (no write freeze)`
			: `Write freeze: confirmed (${EXPORT_CONFIRMATION})`
	].join('\n');
}

/**
 * @param {string[]} [argv]
 * @param {{ fetchImpl?: typeof fetch, now?: () => Date }} [deps]
 * @returns {Promise<number>}
 */
export async function main(argv = process.argv.slice(2), deps = {}) {
	let options;
	try {
		options = parseExportArgs(argv);
	} catch (error) {
		console.error(`${errorMessage(error)}\n\n${USAGE}`);
		return 2;
	}
	if (options.help) {
		console.log(USAGE);
		return 0;
	}
	if (
		!options.projectId ||
		!options.databaseId ||
		!options.outPath ||
		!options.accessTokenFile
	) {
		console.error(`--project, --database, --access-token-file, and --out are required.\n\n${USAGE}`);
		return 2;
	}
	if (options.rehearsal) {
		if (!options.readTime) {
			console.error(`--rehearsal requires --read-time.\n\n${USAGE}`);
			return 2;
		}
		if (options.confirmFreeze) {
			console.error(`--rehearsal must not be combined with --confirm-freeze.\n\n${USAGE}`);
			return 2;
		}
	} else if (!options.confirmFreeze) {
		console.error(`The final cutover export requires --confirm-freeze ${EXPORT_CONFIRMATION}.\n\n${USAGE}`);
		return 2;
	}

	let accessToken;
	try {
		accessToken = await readAccessTokenFile(options.accessTokenFile);
	} catch (error) {
		if (error instanceof MigrationError) {
			console.error(`Export failed [${error.code}]: ${error.message}`);
			return 1;
		}
		console.error('Export failed: the access token file could not be read.');
		return 3;
	}

	try {
		const result = await exportSnapshot({
			projectId: options.projectId,
			databaseId: options.databaseId,
			outPath: options.outPath,
			accessToken,
			confirmation: options.confirmFreeze,
			rehearsal: options.rehearsal,
			readTime: options.readTime,
			fetchImpl: deps.fetchImpl,
			now: deps.now
		});

		if (options.json) {
			console.log(
				JSON.stringify(
					{
						ok: true,
						projectId: result.projectId,
						databaseId: result.databaseId,
						exportedAt: result.exportedAt,
						snapshotMode: result.snapshotMode,
						readTime: result.readTime,
						counts: result.counts,
						totalDocuments: result.totalDocuments,
						output: result.path,
						sha256: result.sha256,
						bytes: result.bytes
					},
					null,
					2
				)
			);
		} else if (options.quiet) {
			console.log(result.path);
		} else {
			console.log(formatExportSummary(result));
		}
		return 0;
	} catch (error) {
		if (error instanceof MigrationError) {
			console.error(`Export failed [${error.code}]: ${error.message}`);
			if (USAGE_ERROR_CODES.has(error.code)) return 2;
			if (error.code === 'output-write-failed' || error.code === 'output-path-invalid') return 3;
			return 1;
		}
		console.error('Export failed: an unexpected error occurred.');
		return 3;
	}
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
	main().then((code) => {
		process.exitCode = code;
	});
}
