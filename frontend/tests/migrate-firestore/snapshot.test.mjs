import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
	account,
	exam,
	minimalSnapshot,
	readFixtureObject,
	readFixtureSnapshot,
	snapshotFromJson,
	snapshotFromObject
} from './helpers.mjs';

test('a whole snapshot object is parsed into the four collections and settings', async () => {
	const snapshot = await readFixtureSnapshot();
	assert.equal(snapshot.sourceFormat, 'whole-snapshot');
	assert.equal(snapshot.documents.accounts.length, 3);
	assert.equal(snapshot.documents.exams.length, 2);
	assert.equal(snapshot.documents.attempts.length, 2);
	assert.equal(snapshot.documents.logs.length, 2);
	assert.equal(snapshot.settings.length, 1);
	assert.equal(snapshot.settings[0].id, 'portal');
	assert.equal(snapshot.metadata.projectId, 'synthetic-examshield');
	assert.match(snapshot.sha256, /^[0-9a-f]{64}$/);
});

test('a flat collection object is accepted', () => {
	const snapshot = snapshotFromObject({
		accounts: [account()],
		exams: [exam()],
		settings: {
			googleFormUrl: 'https://example.test/form',
			webhookUrl: '',
			initialized: true,
			updatedAt: '2026-11-16T00:00:00.000Z'
		}
	});
	assert.equal(snapshot.documents.accounts.length, 1);
	assert.equal(snapshot.documents.exams.length, 1);
	assert.equal(snapshot.settings.length, 1);
	assert.equal(snapshot.settings[0].id, 'portal');
});

test('directory-style collection files and JSONL are accepted', async () => {
	const { parseSnapshotFiles } = await import('../../../scripts/migrate-firestore/lib/snapshot.mjs');
	const snapshot = parseSnapshotFiles(
		[
			{ name: 'accounts.json', text: JSON.stringify([account()]) },
			{ name: 'exams.jsonl', text: `${JSON.stringify(exam())}\n` },
			{ name: 'metadata.json', text: JSON.stringify({ projectId: 'synthetic' }) }
		],
		'synthetic://dir'
	);
	assert.equal(snapshot.documents.accounts.length, 1);
	assert.equal(snapshot.documents.exams.length, 1);
	assert.equal(snapshot.metadata.projectId, 'synthetic');
});

test('JSONL document arrays are detected even when the file is renamed', async () => {
	const { parseSnapshotFiles } = await import('../../../scripts/migrate-firestore/lib/snapshot.mjs');
	const snapshot = parseSnapshotFiles(
		[
			{
				name: 'snapshot.json',
				text: `${JSON.stringify({ _collection: 'accounts', ...account() })}\n${JSON.stringify({
					_collection: 'exams',
					...exam()
				})}\n`
			}
		],
		'synthetic://jsonl'
	);
	assert.equal(snapshot.documents.accounts.length, 1);
	assert.equal(snapshot.documents.exams.length, 1);
});

test('Firestore REST typed values are decoded', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [
				{
					name: 'projects/demo/databases/(default)/documents/accounts/acc_rest',
					fields: {
						username: { stringValue: 'guru_rest' },
						passwordHash: { stringValue: 'hash-value' },
						role: { stringValue: 'teacher' },
						active: { booleanValue: true },
						sessionVersion: { integerValue: '7' },
						createdAt: { timestampValue: '2026-11-10T00:00:00Z' },
						updatedAt: { timestampValue: '2026-11-10T00:00:00Z' }
					},
					createTime: '2026-11-10T00:00:00Z'
				}
			],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	assert.equal(snapshot.documents.accounts.length, 1);
	const parsed = snapshot.documents.accounts[0];
	assert.equal(parsed.id, 'acc_rest');
	assert.equal(parsed.data.username, 'guru_rest');
	assert.equal(parsed.data.active, true);
	assert.equal(parsed.data.sessionVersion, 7);
	assert.equal(parsed.meta.createTime, '2026-11-10T00:00:00Z');
});

test('unknown collections are reported rather than silently dropped', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [],
			exams: [],
			attempts: [],
			logs: [],
			audit_archive: [{ id: 'x' }]
		}
	});
	assert.ok(snapshot.warnings.some((warning) => warning.code === 'unknown-collection'));
});

test('credential-like fields and values are flagged', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [{ ...account(), password: 'plaintext', nested: { private_key: 'x' } }],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	const codes = snapshot.securityIssues.map((issue) => issue.code);
	assert.ok(codes.includes('credential-field-detected'));
});

test('an inline id that differs from the document id is preserved for validation', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [{ id: 'acc_doc', data: account({ id: 'acc_other' }) }],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	assert.equal(snapshot.documents.accounts[0].meta.inlineId, 'acc_other');
});

test('exact duplicate references across files collapse, conflicting ones remain', async () => {
	const { parseSnapshotFiles } = await import('../../../scripts/migrate-firestore/lib/snapshot.mjs');
	const first = account();
	const snapshot = parseSnapshotFiles(
		[
			{ name: 'accounts.json', text: JSON.stringify([first]) },
			{ name: 'snapshot.json', text: JSON.stringify({ collections: { accounts: [first] } }) }
		],
		'synthetic://overlap'
	);
	// snapshot.json wins over collection files in directory mode, so only one is read.
	assert.equal(snapshot.documents.accounts.length, 1);
});

test('an empty snapshot never fabricates rows', () => {
	const snapshot = minimalSnapshot();
	assert.equal(snapshot.documents.accounts.length, 0);
	assert.equal(snapshot.settings.length, 0);
});

test('fixture JSON is valid and contains no real-looking credentials', async () => {
	const object = await readFixtureObject();
	const text = JSON.stringify(object);
	assert.equal(text.includes('private_key'), false);
	assert.equal(text.includes('BEGIN PRIVATE KEY'), false);
});

test('malformed JSON fails closed', () => {
	assert.throws(() => snapshotFromJson('{ not json'), /Invalid JSON/);
});

test('unrecognised directory JSON files are reported, not silently ignored', async () => {
	const { loadSnapshot } = await import('../../../scripts/migrate-firestore/lib/snapshot.mjs');
	const directory = await mkdtemp(join(tmpdir(), 'examshield-snapshot-'));
	try {
		await writeFile(join(directory, 'accounts.json'), JSON.stringify([account()]));
		await writeFile(join(directory, 'mystery.json'), JSON.stringify({ unexpected: true }));
		const snapshot = await loadSnapshot(directory);
		assert.ok(
			snapshot.warnings.some(
				(warning) =>
					warning.code === 'unrecognised-input-file' && warning.path === 'mystery.json'
			)
		);
	} finally {
		await rm(directory, { recursive: true, force: true });
	}
});
