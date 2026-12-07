import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { createFileDatabase } from '../src/lib/server/db/file.js';

test('attempt lookups remain correct through creation, mutation, duplicate IDs and reload', async () => {
	const dir = await mkdtemp(join(tmpdir(), 'examshield-index-'));
	try {
		await writeFile(join(dir, 'store.json'), JSON.stringify({ accounts: [{ id: 'a' }], exams: [], logs: [], settings: { initialized: true }, attempts: [{ id: 'old', status: 'active' }, { id: 'old', status: 'finished' }] }));
		const db = createFileDatabase(dir);
		await db.init();
		assert.equal((await db.findAttemptStatus('old')).status, 'active');
		assert.equal(await db.findAttemptStatus('missing'), null);
		await db.createAttempt({ id: 'new', status: 'active' });
		await db.mutateAttempt('new', () => ({ status: 'finished' }));
		assert.equal((await db.findAttemptStatus('new')).status, 'finished');
		await db.mutateAttempt('new', () => ({ id: 'renamed' }));
		assert.equal(await db.findAttemptStatus('new'), null);
		assert.equal((await db.findAttemptStatus('renamed')).status, 'finished');
		const reloaded = createFileDatabase(dir);
		await reloaded.init();
		assert.equal((await reloaded.findAttemptStatus('renamed')).status, 'finished');
		assert.equal((await reloaded.findAttemptStatus('old')).status, 'active');
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});
