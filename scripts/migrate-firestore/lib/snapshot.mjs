/**
 * Read a local Firestore snapshot without contacting any network service.
 *
 * Supported inputs:
 *  - a single JSON snapshot object
 *  - a JSON array of documents (each carrying `_collection`/`collection`)
 *  - a JSONL file of documents
 *  - a directory containing `accounts.json`, `exams.json`, `attempts.json`,
 *    `logs.json`, `settings.json`, or the same names under `collections/`
 *
 * Recognised document wrappers are `{id, data}`, `{documentId, data}`,
 * `{id, ...fields}`, and Firestore REST `{name, fields}` shapes. Document
 * metadata such as `createTime`, `_createTime`, `updateTime`, and `_updateTime`
 * is preserved for timestamp fallback. Unrecognised top-level keys are reported
 * so no collection is dropped silently.
 */

import { createHash } from 'node:crypto';
import { readdir, readFile, stat } from 'node:fs/promises';
import { basename, join, resolve } from 'node:path';

import {
	DOCUMENT_COLLECTIONS,
	FORBIDDEN_KEY_PATTERN,
	FORBIDDEN_VALUE_PATTERN,
	SETTINGS_COLLECTION,
	TOP_LEVEL_KEYS
} from './constants.mjs';
import { MigrationError } from './errors.mjs';

const COLLECTION_NAMES = [...DOCUMENT_COLLECTIONS, SETTINGS_COLLECTION];

/**
 * @typedef {{ id: string, data: Record<string, unknown>, meta: Record<string, unknown>, path: string }} SnapshotDocument
 * @typedef {{
 *   sourcePath: string,
 *   sourceFormat: string,
 *   sha256: string,
 *   bytes: number,
 *   documents: Record<string, SnapshotDocument[]>,
 *   settings: SnapshotDocument[],
 *   metadata: Record<string, unknown>,
 *   topLevelKeys: string[],
 *   warnings: {code: string, path: string, message: string}[],
 *   securityIssues: {code: string, path: string, message: string}[]
 * }} Snapshot
 */

/**
 * @param {string} inputPath
 * @returns {Promise<Snapshot>}
 */
export async function loadSnapshot(inputPath) {
	const resolved = resolve(inputPath);
	let info;
	try {
		info = await stat(resolved);
	} catch (error) {
		throw new MigrationError('input-unreadable', 'The input snapshot path cannot be read.', {
			cause: error
		});
	}

	/** @type {{ text: string, name: string }[]} */
	const files = [];
	if (info.isDirectory()) {
		files.push(...(await readSnapshotDirectory(resolved)));
	} else if (info.isFile()) {
		const name = basename(resolved);
		const jsonlName = name.replace(/\.jsonl$/i, '.json');
		const known = /\.jsonl$/i.test(name)
			? COLLECTION_NAMES.includes(jsonlName) || jsonlName === 'metadata.json'
				? jsonlName
				: 'snapshot.json'
			: COLLECTION_NAMES.includes(name) || name === 'metadata.json'
				? name
				: 'snapshot.json';
		files.push({ name: known, text: await readFile(resolved, 'utf8') });
	} else {
		throw new MigrationError('input-unreadable', 'The input snapshot must be a file or directory.');
	}

	if (files.length === 0) {
		throw new MigrationError('input-empty', 'The input snapshot contains no recognised files.');
	}

	return parseSnapshotFiles(files, resolved);
}

/**
 * @param {string} directory
 * @returns {Promise<{text: string, name: string}[]>}
 */
async function readSnapshotDirectory(directory) {
	const entries = await readdir(directory, { withFileTypes: true });
	const files = [];
	const candidates = [];

	for (const entry of entries) {
		if (!entry.isFile()) continue;
		if (!/\.(json|jsonl)$/i.test(entry.name)) continue;
		const path = join(directory, entry.name);
		candidates.push(path);
	}

	const collectionsDirectory = join(directory, 'collections');
	try {
		const nested = await readdir(collectionsDirectory, { withFileTypes: true });
		for (const entry of nested) {
			if (!entry.isFile()) continue;
			if (!/\.(json|jsonl)$/i.test(entry.name)) continue;
			candidates.push(join(collectionsDirectory, entry.name));
		}
	} catch {
		// Optional directory.
	}

	for (const path of candidates.sort()) {
		const name = basename(path).replace(/\.jsonl$/i, '.json');
		files.push({
			name:
				name === 'snapshot.json' || name === 'metadata.json' || COLLECTION_NAMES.includes(name)
					? name
					: basename(path),
			text: await readFile(path, 'utf8')
		});
	}

	// A whole-snapshot file wins over individual collection files.
	const snapshotFile = files.find((file) => file.name === 'snapshot.json');
	if (snapshotFile) return [snapshotFile];
	return files;
}

/**
 * @param {{text: string, name: string}[]} files
 * @param {string} sourcePath
 * @returns {Snapshot}
 */
export function parseSnapshotFiles(files, sourcePath) {
	const hash = createHash('sha256');
	let bytes = 0;
	for (const file of files) {
		hash.update(file.text);
		bytes += Buffer.byteLength(file.text, 'utf8');
	}
	const sha256 = hash.digest('hex');

	/** @type {Record<string, SnapshotDocument[]>} */
	const documents = Object.fromEntries(DOCUMENT_COLLECTIONS.map((name) => [name, []]));
	/** @type {SnapshotDocument[]} */
	let settings = [];
	/** @type {Record<string, unknown>} */
	let metadata = {};
	const topLevelKeys = [];
	const warnings = [];
	const securityIssues = [];
	let sourceFormat = 'snapshot-json';

	for (const file of files) {
		const normalizedName = file.name.replace(/\.jsonl$/i, '.json');
		if (normalizedName === 'metadata.json') {
			const parsed = parseJson(file.text, file.name);
			metadata = { ...metadata, ...asObject(parsed) };
			continue;
		}

		const parsed = isJsonLines(file)
			? file.text
					.split(/\r?\n/)
					.filter((line) => line.trim() !== '')
					.map((line, index) => parseJson(line, `${file.name}:${index + 1}`))
			: parseJson(file.text, file.name);

		if (normalizedName === 'snapshot.json') {
			const result = collectFromSnapshotObject(parsed, file.name, warnings);
			for (const name of DOCUMENT_COLLECTIONS) {
				documents[name].push(...(result.documents[name] ?? []));
			}
			settings.push(...result.settings);
			metadata = { ...metadata, ...result.metadata };
			topLevelKeys.push(...result.topLevelKeys);
			sourceFormat = 'whole-snapshot';
			continue;
		}

		const collectionName = normalizedName.replace(/\.json$/i, '');
		if (collectionName === 'settings') {
			settings.push(...normaliseSettingsInput(parsed, file.name));
		} else if (DOCUMENT_COLLECTIONS.includes(collectionName)) {
			documents[collectionName].push(
				...normaliseDocumentList(parsed, collectionName, file.name)
			);
		} else if (Array.isArray(parsed)) {
			// Collection-less document array: each document must name its collection.
			const result = collectFromDocumentArray(parsed, file.name, warnings);
			for (const name of DOCUMENT_COLLECTIONS) {
				documents[name].push(...(result.documents[name] ?? []));
			}
			settings.push(...result.settings);
			topLevelKeys.push(...result.topLevelKeys);
			sourceFormat = 'document-array';
		} else {
			// Unknown file content is a data-loss risk.
			warnings.push({
				code: 'unrecognised-input-file',
				path: file.name,
				message: 'The file does not match a known snapshot shape and was not migrated.'
			});
		}
	}

	for (const name of Object.keys(documents)) {
		documents[name] = dedupeExactReferences(documents[name]);
	}
	settings = dedupeExactReferences(settings);

	scanForSecrets([...Object.values(documents).flat(), ...settings], securityIssues);

	return {
		sourcePath,
		sourceFormat,
		sha256,
		bytes,
		documents,
		settings,
		metadata,
		topLevelKeys,
		warnings,
		securityIssues
	};
}

/** @param {string} text @param {string} name */
function parseJson(text, name) {
	try {
		return JSON.parse(text);
	} catch (error) {
		throw new MigrationError('input-invalid-json', `Invalid JSON in ${name}.`, { cause: error });
	}
}

/** @param {{text: string, name: string}} file */
function isJsonLines(file) {
	const lines = file.text
		.split(/\r?\n/)
		.map((line) => line.trim())
		.filter(Boolean);
	if (lines.length === 0) return false;
	const looksLikeDocumentLines = lines.every(
		(line) => line.startsWith('{') || line.startsWith('[')
	);
	if (/\.jsonl$/i.test(file.name)) return looksLikeDocumentLines;
	// A single-line JSON value is normal JSON, not JSONL. Multiple independent
	// document lines are accepted even when a caller renamed the file.
	return lines.length > 1 && looksLikeDocumentLines;
}

/**
 * @param {unknown} raw
 * @param {string} path
 * @param {{code: string, path: string, message: string}[]} warnings
 */
function collectFromSnapshotObject(raw, path, warnings) {
	/** @type {Record<string, SnapshotDocument[]>} */
	const documents = Object.fromEntries(DOCUMENT_COLLECTIONS.map((name) => [name, []]));
	/** @type {SnapshotDocument[]} */
	let settings = [];
	/** @type {Record<string, unknown>} */
	let metadata = {};
	/** @type {string[]} */
	const topLevelKeys = [];

	if (Array.isArray(raw)) {
		return collectFromDocumentArray(raw, path, warnings);
	}
	const root = asObject(raw);
	for (const [key, value] of Object.entries(root)) {
		if (!TOP_LEVEL_KEYS.has(key)) {
			topLevelKeys.push(key);
			warnings.push({
				code: 'unknown-top-level-key',
				path: `${path}.${key}`,
				message: 'Unrecognised top-level key; it is not part of the migrated dataset.'
			});
			continue;
		}
		if (key === 'metadata' || key === '_metadata') {
			metadata = { ...metadata, ...asObject(value) };
		} else if (key === 'projectId') {
			metadata.projectId = value;
		} else if (key === 'exportedAt') {
			metadata.exportedAt = value;
		} else if (key === 'formatVersion') {
			metadata.formatVersion = value;
		} else if (key === 'collections') {
			const collections = asObject(value);
			for (const [name, collection] of Object.entries(collections)) {
				if (name === SETTINGS_COLLECTION) {
					settings.push(...normaliseSettingsInput(collection, `${path}.collections.settings`));
				} else if (DOCUMENT_COLLECTIONS.includes(name)) {
					documents[name].push(
						...normaliseDocumentList(collection, name, `${path}.collections.${name}`)
					);
				} else {
					topLevelKeys.push(`collections.${name}`);
					warnings.push({
						code: 'unknown-collection',
						path: `${path}.collections.${name}`,
						message: 'Unknown collection; its documents were not migrated.'
					});
				}
			}
		} else if (key === 'settings') {
			settings.push(...normaliseSettingsInput(value, `${path}.settings`));
		} else if (DOCUMENT_COLLECTIONS.includes(key)) {
			documents[key].push(...normaliseDocumentList(value, key, `${path}.${key}`));
		}
	}
	return { documents, settings, metadata, topLevelKeys };
}

/**
 * @param {unknown[]} raw
 * @param {string} path
 * @param {{code: string, path: string, message: string}[]} warnings
 */
function collectFromDocumentArray(raw, path, warnings) {
	/** @type {Record<string, SnapshotDocument[]>} */
	const documents = Object.fromEntries(DOCUMENT_COLLECTIONS.map((name) => [name, []]));
	/** @type {SnapshotDocument[]} */
	const settings = [];
	const topLevelKeys = [];

	for (let index = 0; index < raw.length; index += 1) {
		const item = asObject(raw[index]);
		const collection = item._collection ?? item.collection;
		if (typeof collection !== 'string') {
			warnings.push({
				code: 'document-without-collection',
				path: `${path}[${index}]`,
				message: 'Document array item has no _collection/collection field; not migrated.'
			});
			continue;
		}
		const document = normaliseDocument(item, `${path}[${index}]`, warnings);
		if (!document) continue;
		if (collection === SETTINGS_COLLECTION) {
			settings.push(document);
		} else if (DOCUMENT_COLLECTIONS.includes(collection)) {
			documents[collection].push(document);
		} else {
			topLevelKeys.push(collection);
			warnings.push({
				code: 'unknown-collection',
				path: `${path}[${index}]`,
				message: 'Unknown collection; the document was not migrated.'
			});
		}
	}
	return { documents, settings, metadata: {}, topLevelKeys };
}

/**
 * @param {unknown} raw
 * @param {string} collection
 * @param {string} path
 * @returns {SnapshotDocument[]}
 */
function normaliseDocumentList(raw, collection, path) {
	const items = Array.isArray(raw)
		? raw
		: Array.isArray(asObject(raw).documents)
			? asObject(raw).documents
			: [raw];
	const warnings = [];
	const documents = [];
	for (let index = 0; index < items.length; index += 1) {
		const document = normaliseDocument(items[index], `${path}[${index}]`, warnings);
		if (document) documents.push(document);
	}
	if (warnings.length > 0) {
		throw new MigrationError('input-document-invalid', warnings[0].message, {
			details: { path: warnings[0].path }
		});
	}
	return documents;
}

/**
 * @param {unknown} raw
 * @param {string} path
 * @returns {SnapshotDocument[]}
 */
function normaliseSettingsInput(raw, path) {
	if (Array.isArray(raw)) {
		return raw.map((item, index) => normaliseDocument(item, `${path}[${index}]`, [])).filter(Boolean);
	}
	const object = asObject(raw);
	if (
		'googleFormUrl' in object ||
		'webhookUrl' in object ||
		'initialized' in object ||
		'updatedAt' in object
	) {
		return [
			{
				id: typeof object.id === 'string' && object.id !== '' ? object.id : 'portal',
				data: stripInlineId(object),
				meta: {},
				path
			}
		];
	}
	const documents = Array.isArray(object.documents) ? object.documents : [raw];
	return documents
		.map((item, index) => normaliseDocument(item, `${path}[${index}]`, []))
		.filter(Boolean);
}

/**
 * @param {unknown} raw
 * @param {string} path
 * @param {{code: string, path: string, message: string}[]} warnings
 * @returns {SnapshotDocument | null}
 */
function normaliseDocument(raw, path, warnings) {
	if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
		warnings.push({
			code: 'document-not-object',
			path,
			message: 'Document is not an object; not migrated.'
		});
		return null;
	}
	const object = /** @type {Record<string, unknown>} */ (raw);

	// Firestore REST document shape: { name, fields, createTime, updateTime }
	if (typeof object.name === 'string' && object.fields && typeof object.fields === 'object') {
		const id = object.name.split('/').pop();
		if (!id) {
			warnings.push({
				code: 'document-id-missing',
				path,
				message: 'REST document name has no terminal document id.'
			});
			return null;
		}
		return {
			id,
			data: stripInlineId(decodeFirestoreMap(asObject(object.fields))),
			meta: withInlineId(readDocumentMeta(object), decodeFirestoreMap(asObject(object.fields)), id),
			path
		};
	}

	if (object.data && typeof object.data === 'object' && !Array.isArray(object.data)) {
		const inlineId =
			typeof object.id === 'string'
				? object.id
				: typeof object.documentId === 'string'
					? object.documentId
					: typeof object._id === 'string'
						? object._id
						: undefined;
		if (!inlineId) {
			warnings.push({
				code: 'document-id-missing',
				path,
				message: 'Document wrapper has data but no id/documentId; not migrated.'
			});
			return null;
		}
		const decoded = decodeFirestoreMap(asObject(object.data));
		const data = stripInlineId(decoded);
		return {
			id: inlineId,
			data,
			meta: withInlineId(readDocumentMeta(object), decoded, inlineId),
			path
		};
	}

	const inlineId =
		typeof object.id === 'string'
			? object.id
			: typeof object.documentId === 'string'
				? object.documentId
				: typeof object._id === 'string'
					? object._id
					: undefined;
	if (!inlineId) {
		warnings.push({
			code: 'document-id-missing',
			path,
			message: 'Document has no id/documentId field; not migrated.'
		});
		return null;
	}
	const decoded = decodeFirestoreMap(object);
	const data = stripInlineId(decoded);
	return {
		id: inlineId,
		data,
		meta: withInlineId(readDocumentMeta(object), decoded, inlineId),
		path
	};
}

/**
 * Remember an inline `id` field when it disagrees with the document id. The
 * transform treats a mismatch as a collision instead of silently picking one.
 * @param {Record<string, unknown>} meta
 * @param {Record<string, unknown>} data
 * @param {string} documentId
 */
function withInlineId(meta, data, documentId) {
	if (typeof data.id === 'string' && data.id !== documentId) {
		return { ...meta, inlineId: data.id };
	}
	return meta;
}

/**
 * Remove identifier and document-metadata fields from the user data so they are
 * not mistaken for unknown application fields. The identifier is preserved in
 * `SnapshotDocument.id`; mismatches are validated later.
 * @param {Record<string, unknown>} object
 */
function stripInlineId(object) {
	const data = { ...object };
	delete data.id;
	delete data._id;
	delete data.documentId;
	delete data._collection;
	delete data.collection;
	for (const key of Object.keys(data)) {
		if (/^_?(?:create|update)_?time$/i.test(key)) delete data[key];
		if (key === '_documentId') delete data[key];
	}
	return data;
}

/**
 * @param {Record<string, unknown>} object
 * @returns {Record<string, unknown>}
 */
function readDocumentMeta(object) {
	/** @type {Record<string, unknown>} */
	const meta = {};
	for (const key of ['createTime', '_createTime', 'create_time', 'updateTime', '_updateTime', 'update_time']) {
		if (object[key] !== undefined) meta[key.replace(/^_/, '')] = object[key];
	}
	return meta;
}

/**
 * Decode Firestore REST typed values when present. Plain JSON passes through.
 * @param {unknown} value
 * @returns {unknown}
 */
function decodeFirestoreValue(value) {
	if (!value || typeof value !== 'object' || Array.isArray(value)) return value;
	const object = /** @type {Record<string, unknown>} */ (value);
	const keys = Object.keys(object);
	if (keys.length !== 1) {
		return Object.fromEntries(
			Object.entries(object).map(([key, nested]) => [key, decodeFirestoreValue(nested)])
		);
	}
	const key = keys[0];
	const nested = object[key];
	if (key === 'nullValue') return null;
	if (key === 'booleanValue') return Boolean(nested);
	if (key === 'integerValue') return Number(nested);
	if (key === 'doubleValue') return Number(nested);
	if (key === 'stringValue') return String(nested);
	if (key === 'timestampValue') return String(nested);
	if (key === 'referenceValue') return String(nested);
	if (key === 'bytesValue') return String(nested);
	if (key === 'mapValue') {
		const map = asObject(nested);
		return decodeFirestoreMap(asObject(map.fields));
	}
	if (key === 'arrayValue') {
		const array = asObject(nested);
		const values = Array.isArray(array.values) ? array.values : [];
		return values.map(decodeFirestoreValue);
	}
	return Object.fromEntries(
		Object.entries(object).map(([name, item]) => [name, decodeFirestoreValue(item)])
	);
}

/** @param {Record<string, unknown>} fields */
function decodeFirestoreMap(fields) {
	/** @type {Record<string, unknown>} */
	const output = {};
	for (const [key, value] of Object.entries(fields)) {
		output[key] = decodeFirestoreValue(value);
	}
	return output;
}

/**
 * Exact duplicate references from overlapping files are collapsed; documents
 * with the same id but different content are kept for the collision report.
 * @param {SnapshotDocument[]} documents
 */
function dedupeExactReferences(documents) {
	const seen = new Map();
	const output = [];
	for (const document of documents) {
		const signature = JSON.stringify(document.data);
		const previous = seen.get(document.id);
		if (previous === signature) continue;
		if (previous !== undefined) {
			output.push(document);
			continue;
		}
		seen.set(document.id, signature);
		output.push(document);
	}
	return output;
}

/**
 * @param {SnapshotDocument[]} documents
 * @param {{code: string, path: string, message: string}[]} issues
 */
function scanForSecrets(documents, issues) {
	for (const document of documents) {
		visit(document.data, document.path, issues, new Set());
	}
}

/**
 * @param {unknown} value
 * @param {string} path
 * @param {{code: string, path: string, message: string}[]} issues
 * @param {Set<unknown>} seen
 */
function visit(value, path, issues, seen) {
	if (!value || typeof value !== 'object') {
		if (typeof value === 'string' && FORBIDDEN_VALUE_PATTERN.test(value)) {
			issues.push({
				code: 'credential-material-detected',
				path,
				message: 'A value looks like credential material. Remove it before migrating.'
			});
		}
		return;
	}
	if (seen.has(value)) return;
	seen.add(value);
	if (Array.isArray(value)) {
		for (let index = 0; index < value.length; index += 1) {
			visit(value[index], `${path}[${index}]`, issues, seen);
		}
		return;
	}
	for (const [key, nested] of Object.entries(value)) {
		if (FORBIDDEN_KEY_PATTERN.test(key)) {
			issues.push({
				code: 'credential-field-detected',
				path: `${path}.${key}`,
				message: 'A credential-like field was found. The snapshot must contain hashes only, never plaintext credentials.'
			});
		}
		visit(nested, `${path}.${key}`, issues, seen);
	}
}

/** @param {unknown} value */
function asObject(value) {
	return value && typeof value === 'object' && !Array.isArray(value)
		? /** @type {Record<string, unknown>} */ (value)
		: {};
}
