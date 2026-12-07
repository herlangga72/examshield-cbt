import assert from 'node:assert/strict';
import { access, mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DatabaseSync } from 'node:sqlite';
import test from 'node:test';

import { APPLY_CONFIRMATION } from '../../../scripts/migrate-firestore/lib/constants.mjs';
import { applyToLocalSqlite, resolveLocalTarget } from '../../../scripts/migrate-firestore/lib/apply.mjs';
import { buildReport } from '../../../scripts/migrate-firestore/lib/report.mjs';
import { buildSqlBundle, writeSqlBundle } from '../../../scripts/migrate-firestore/lib/sql.mjs';
import { transformSnapshot } from '../../../scripts/migrate-firestore/lib/transform.mjs';
import {
	account,
	exam,
	readFixtureSnapshot,
	snapshotFromObject
} from './helpers.mjs';

const MIGRATIONS = fileURLToPath(new URL('../../../backend/migrations', import.meta.url));

/** @param {() => Promise<void>} body */
async function withTempDir(body) {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-migrate-'));
	try {
		await body(directory);
	} finally {
		await rm(directory, { recursive: true, force: true });
	}
}

test('apply creates a new local database and verifies every row', async () => {
	await withTempDir(async (directory) => {
		const snapshot = await readFixtureSnapshot();
		const plan = transformSnapshot(snapshot);
		const target = join(directory, 'rehearsal.db');
		const result = await applyToLocalSqlite({
			plan,
			targetPath: target,
			migrationsDir: MIGRATIONS,
			confirmation: APPLY_CONFIRMATION
		});
		assert.deepEqual(result.counts, {
			accounts: 3,
			exams: 2,
			attempts: 2,
			logs: 2,
			settings: 1
		});
		assert.deepEqual(result.integrity, ['ok']);

		const database = new DatabaseSync(target);
		const active = database
			.prepare('SELECT status, unlock_code, last_resume_at, revision FROM attempts WHERE id = ?')
			.get('attempt_active');
		assert.equal(active.status, 'active');
		assert.equal(active.unlock_code, '123456');
		assert.equal(active.last_resume_at, '2026-11-16T00:22:00.000Z');
		assert.ok(Number(active.revision) >= 1);
		const log = database.prepare('SELECT reason, created_at FROM logs WHERE id = ?').get('log_violation');
		assert.equal(log.reason, 'Memuat ulang halaman ujian');
		assert.equal(log.created_at, '2026-11-16T00:19:00.000Z');
		const settings = database.prepare('SELECT id, created_at, updated_at FROM settings').get();
		assert.deepEqual(
			{ id: settings.id, created_at: settings.created_at, updated_at: settings.updated_at },
			{ id: 'portal', created_at: settings.updated_at, updated_at: settings.updated_at }
		);
		database.close();
	});
});

test('generated SQL is deterministic and escapes single quotes', () => {
	const snapshot = snapshotWith([
		account({ username: 'guru_uji' }),
		account({ id: 'a2', username: 'guru_lain' })
	]);
	const plan = transformSnapshot(snapshot);
	// usernames cannot contain quotes; use an accepted free-text field instead.
	plan.rows.accounts[0].username = "guru'uji";
	const first = buildSqlBundle(plan);
	const second = buildSqlBundle(plan);
	assert.equal(first.sha256, second.sha256);
	assert.equal(first.sql.includes("'guru''uji'"), true);
	assert.equal(first.sql.includes('BEGIN'), false);
});

test('SQL bundle refuses a plan with validation errors', () => {
	assert.throws(
		() => buildSqlBundle({ rows: {}, errors: [{ code: 'x' }] }),
		/validation errors/
	);
});

test('writeSqlBundle uses owner-only files and refuses overwrites', async () => {
	await withTempDir(async (directory) => {
		const snapshot = await readFixtureSnapshot();
		const plan = transformSnapshot(snapshot);
		const bundle = buildSqlBundle(plan);
		const report = buildReport({ snapshot, plan, mode: 'dry-run', sql: bundle });
		const output = join(directory, 'bundle');
		const written = await writeSqlBundle(bundle, { report, outputDir: output });
		const mode = (await stat(written.dataPath)).mode & 0o777;
		assert.equal(mode, 0o600);
		const text = await readFile(written.dataPath, 'utf8');
		assert.equal(text.includes('INSERT INTO accounts'), true);
		const manifest = JSON.parse(await readFile(written.manifestPath, 'utf8'));
		assert.equal(manifest.dataSha256, bundle.sha256);
		await assert.rejects(
			() => writeSqlBundle(bundle, { report, outputDir: output }),
			/Refusing to overwrite/
		);
	});
});

test('apply refuses remote URLs and existing files', async () => {
	assert.throws(() => resolveLocalTarget('libsql://example.turso.io'), /refuses URLs/);
	assert.throws(() => resolveLocalTarget('https://example.test/db'), /refuses URLs/);

	await withTempDir(async (directory) => {
		const snapshot = await readFixtureSnapshot();
		const plan = transformSnapshot(snapshot);
		const target = join(directory, 'existing.db');
		await (await import('node:fs/promises')).writeFile(target, 'not empty');
		await assert.rejects(
			() =>
				applyToLocalSqlite({
					plan,
					targetPath: target,
					migrationsDir: MIGRATIONS,
					confirmation: APPLY_CONFIRMATION
				}),
			/Refusing to modify an existing file/
		);
	});
});

test('apply requires the exact confirmation phrase', async () => {
	await withTempDir(async (directory) => {
		const snapshot = await readFixtureSnapshot();
		const plan = transformSnapshot(snapshot);
		await assert.rejects(
			() =>
				applyToLocalSqlite({
					plan,
					targetPath: join(directory, 'db.sqlite'),
					migrationsDir: MIGRATIONS,
					confirmation: 'yes'
				}),
			/Refusing to apply without/
		);
	});
});

test('apply refuses .env paths and plans with errors', async () => {
	await withTempDir(async (directory) => {
		const snapshot = await readFixtureSnapshot();
		const plan = transformSnapshot(snapshot);
		await assert.rejects(
			() =>
				applyToLocalSqlite({
					plan,
					targetPath: join(directory, '.env'),
					migrationsDir: MIGRATIONS,
					confirmation: APPLY_CONFIRMATION
				}),
			/Refusing to use a .env path/
		);
		await assert.rejects(
			() =>
				applyToLocalSqlite({
					plan: { ...plan, errors: [{ code: 'blocked' }] },
					targetPath: join(directory, 'db.sqlite'),
					migrationsDir: MIGRATIONS,
					confirmation: APPLY_CONFIRMATION
				}),
			/validation errors/
		);
	});
});

test('a failed apply rolls back and removes the newly created file', async () => {
	await withTempDir(async (directory) => {
		const snapshot = await readFixtureSnapshot();
		const plan = transformSnapshot(snapshot);
		// Force a primary-key collision that the transform would normally catch,
		// to prove the SQL transaction rolls back and cleans up its own file.
		plan.rows.accounts.push({ ...plan.rows.accounts[0] });
		const target = join(directory, 'failing.db');
		await assert.rejects(() =>
			applyToLocalSqlite({
				plan,
				targetPath: target,
				migrationsDir: MIGRATIONS,
				confirmation: APPLY_CONFIRMATION
			})
		);
		await assert.rejects(() => access(target), /ENOENT/);
	});
});

test('a missing migrations directory fails before creating a database', async () => {
	await withTempDir(async (directory) => {
		const snapshot = await readFixtureSnapshot();
		const plan = transformSnapshot(snapshot);
		const target = join(directory, 'never.db');
		await assert.rejects(
			() =>
				applyToLocalSqlite({
					plan,
					targetPath: target,
					migrationsDir: join(directory, 'missing'),
					confirmation: APPLY_CONFIRMATION
				}),
			/Missing target migration/
		);
		await assert.rejects(() => access(target), /ENOENT/);
	});
});

/** @param {Record<string, unknown>[]} accounts */
function snapshotWith(accounts) {
	return snapshotFromObject({
		collections: { accounts, exams: [exam()], attempts: [], logs: [] }
	});
}
