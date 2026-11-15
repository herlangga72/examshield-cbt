/**
 * Guarded local apply rehearsal.
 *
 * This applies the reviewed schema migrations and the generated data bundle to
 * a *new local SQLite file* through Node's built-in `node:sqlite`. It refuses
 * remote URLs, existing files, symlinks, missing confirmation, and any plan with
 * validation errors. A failed apply rolls back and removes the file that this
 * run created, so it cannot leave a half-imported database behind.
 *
 * It does not connect to Turso. Remote apply remains a separate, explicitly
 * authorized operation using the reviewed SQL bundle and report.
 */

import { existsSync } from 'node:fs';
import { access, lstat, readFile, unlink } from 'node:fs/promises';
import { dirname, isAbsolute, join, resolve } from 'node:path';

import { APPLY_CONFIRMATION, TARGET_MIGRATIONS } from './constants.mjs';
import { MigrationError } from './errors.mjs';

/**
 * @param {unknown} value
 * @returns {string}
 */
export function resolveLocalTarget(value) {
	if (typeof value !== 'string' || value.trim() === '') {
		throw new MigrationError('apply-target-missing', '--target requires a local filesystem path.');
	}
	if (/^[a-z][a-z0-9+.-]*:\/\//i.test(value)) {
		throw new MigrationError(
			'apply-target-remote',
			'Local rehearsal refuses URLs. Only a new local SQLite file may be created.'
		);
	}
	const target = resolve(value);
	if (!isAbsolute(target)) {
		throw new MigrationError('apply-target-invalid', 'Target path must resolve to an absolute path.');
	}
	return target;
}

/**
 * @param {{
 *   plan: ReturnType<import('./transform.mjs').transformSnapshot>,
 *   targetPath: string,
 *   migrationsDir: string,
 *   confirmation: string
 * }} options
 */
export async function applyToLocalSqlite(options) {
	if (options.confirmation !== APPLY_CONFIRMATION) {
		throw new MigrationError(
			'apply-confirmation-required',
			`Refusing to apply without --confirm ${APPLY_CONFIRMATION}.`
		);
	}
	if (options.plan.errors.length > 0) {
		throw new MigrationError(
			'plan-has-errors',
			'Refusing to apply a plan that contains validation errors.'
		);
	}

	const target = resolveLocalTarget(options.targetPath);
	if (target.toLowerCase().endsWith('.env') || target.includes('/.env')) {
		throw new MigrationError('apply-target-invalid', 'Refusing to use a .env path as the target.');
	}
	if (existsSync(target)) {
		const info = await lstat(target);
		if (info.isSymbolicLink()) {
			throw new MigrationError('apply-target-symlink', 'Refusing to write through a symlink.');
		}
		throw new MigrationError(
			'apply-target-exists',
			'Refusing to modify an existing file. Choose a new path for the rehearsal.'
		);
	}
	const parent = dirname(target);
	try {
		await access(parent);
	} catch (error) {
		throw new MigrationError('apply-target-parent-missing', 'The target parent directory must exist.', {
			cause: error
		});
	}

	const migrations = await loadMigrations(options.migrationsDir);
	/** @type {{DatabaseSync: new (path: string) => any}} */
	let sqlite;
	try {
		sqlite = await import('node:sqlite');
	} catch (error) {
		throw new MigrationError(
			'node-sqlite-unavailable',
			'Local apply requires a Node runtime with the built-in node:sqlite module.',
			{cause: error}
		);
	}

	const { buildSqlBundle } = await import('./sql.mjs');
	const bundle = buildSqlBundle(options.plan);
	const database = new sqlite.DatabaseSync(target);
	let committed = false;

	try {
		database.exec('PRAGMA foreign_keys = ON;');
		database.exec('BEGIN IMMEDIATE;');
		for (const migration of migrations) {
			database.exec(migration.sql);
		}
		database.exec(bundle.sql);
		database.exec('COMMIT;');
		committed = true;

		const integrityRows = database.prepare('PRAGMA integrity_check;').all();
		const integrity = integrityRows.map((row) => Object.values(row)[0]);
		if (integrity.length !== 1 || integrity[0] !== 'ok') {
			throw new MigrationError('apply-integrity-failed', 'SQLite integrity_check did not return ok.');
		}

		const counts = {};
		for (const table of ['accounts', 'exams', 'attempts', 'logs', 'settings']) {
			const row = database.prepare(`SELECT count(*) AS count FROM ${table}`).get();
			counts[table] = Number(row.count);
		}
		for (const [table, expected] of Object.entries(bundle.counts)) {
			if (counts[table] !== expected) {
				throw new MigrationError(
					'apply-count-mismatch',
					`Post-apply row count mismatch for ${table}: expected ${expected}, found ${counts[table]}.`
				);
			}
		}
		database.close();
		return {
			target,
			migrations: migrations.map((migration) => migration.name),
			dataSha256: bundle.sha256,
			counts,
			integrity
		};
	} catch (error) {
		try {
			if (!committed) database.exec('ROLLBACK;');
		} catch {
			// Ignore rollback failure; the original error is more useful.
		}
		try {
			database.close();
		} catch {
			// Ignore close failure.
		}
		// The file did not exist before this run, so removing it cannot destroy
		// user data. This keeps a failed rehearsal from looking like success.
		try {
			await unlink(target);
		} catch {
			// Ignore; report the original error.
		}
		throw error;
	}
}

/**
 * @param {string} migrationsDir
 */
export async function loadMigrations(migrationsDir) {
	const directory = resolve(migrationsDir);
	const migrations = [];
	for (const name of TARGET_MIGRATIONS) {
		const path = join(directory, name);
		let sql;
		try {
			sql = await readFile(path, 'utf8');
		} catch (error) {
			throw new MigrationError('migration-file-missing', `Missing target migration ${name}.`, {
				cause: error
			});
		}
		migrations.push({ name, sql });
	}
	return migrations;
}
