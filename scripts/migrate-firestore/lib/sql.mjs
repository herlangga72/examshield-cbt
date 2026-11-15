/**
 * Deterministic SQL generation for the offline migration.
 *
 * The generated bundle is data-only. Apply it after the reviewed backend
 * migrations; it never creates, alters, or drops schema objects. Values are
 * literals because the bundle is meant for an operator-reviewed one-shot import,
 * and every string is escaped by doubling single quotes.
 */

import { createHash } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';

import { MigrationError } from './errors.mjs';

const TABLE_ORDER = ['accounts', 'exams', 'attempts', 'logs', 'settings'];

const COLUMNS = {
	accounts: [
		'id',
		'username',
		'password_hash',
		'role',
		'active',
		'session_version',
		'created_at',
		'updated_at'
	],
	exams: [
		'id',
		'subject',
		'date',
		'start_time',
		'end_time',
		'duration',
		'pin',
		'url',
		'uses_global_url',
		'created_at',
		'updated_at'
	],
	attempts: [
		'id',
		'exam_id',
		'subject',
		'student_name',
		'nisn',
		'client_id',
		'status',
		'started_at',
		'deadline',
		'violations',
		'strikes',
		'unlock_count',
		'unlock_code',
		'unlock_code_updated_at',
		'last_unlock_at',
		'resume_count',
		'last_resume_at',
		'last_violation_at',
		'last_violation_reason',
		'ended_at',
		'exit_reason',
		'extension_count',
		'extended_ms',
		'last_extended_at',
		'last_extension_reason',
		'resume_after_extension',
		'created_at',
		'updated_at'
	],
	logs: [
		'id',
		'attempt_id',
		'kind',
		'reason',
		'total_violations',
		'student_name',
		'nisn',
		'subject',
		'timestamp',
		'created_at'
	],
	settings: [
		'id',
		'google_form_url',
		'webhook_url',
		'initialized',
		'created_at',
		'updated_at'
	]
};

/**
 * @param {{rows: Record<string, Record<string, unknown>[]>, errors: unknown[]}} plan
 * @returns {{sql: string, sha256: string, counts: Record<string, number>, tableOrder: string[]}}
 */
export function buildSqlBundle(plan) {
	if (plan.errors.length > 0) {
		throw new MigrationError(
			'plan-has-errors',
			'Refusing to generate SQL for a plan that contains validation errors.'
		);
	}

	const sections = [
		'-- ExamShield Firestore -> Turso data bundle',
		'-- Generated offline by scripts/migrate-firestore. Data only; no schema changes.',
		'-- Apply after the reviewed backend/migrations SQL and review the report first.',
		'-- Every value is a literal; never commit this file: it contains password hashes.',
		''
	];
	const counts = {};

	for (const table of TABLE_ORDER) {
		const rows = [...plan.rows[table]].sort(compareRows);
		counts[table] = rows.length;
		sections.push(`-- ${table}: ${rows.length} row(s)`);
		for (const row of rows) {
			sections.push(insertStatement(table, row));
		}
		if (rows.length === 0) sections.push(`-- (no rows for ${table})`);
		sections.push('');
	}

	const sql = `${sections.join('\n').trimEnd()}\n`;
	const sha256 = createHash('sha256').update(sql).digest('hex');
	return { sql, sha256, counts, tableOrder: TABLE_ORDER };
}

/**
 * Stable ordering: timestamp first (when the table has a canonical created_at),
 * then primary key. This preserves the legacy list order as far as the target
 * schema records it and keeps regenerated bundles byte-identical.
 * @param {Record<string, unknown>} left
 * @param {Record<string, unknown>} right
 */
function compareRows(left, right) {
	const leftTime = left.created_at ?? left.updated_at ?? '';
	const rightTime = right.created_at ?? right.updated_at ?? '';
	if (leftTime < rightTime) return -1;
	if (leftTime > rightTime) return 1;
	return String(left.id).localeCompare(String(right.id));
}

/**
 * @param {string} table
 * @param {Record<string, unknown>} row
 */
function insertStatement(table, row) {
	const columns = COLUMNS[table];
	const values = columns.map((column) => sqlLiteral(row[column], `${table}.${column}`));
	return `INSERT INTO ${table} (${columns.join(', ')}) VALUES (${values.join(', ')});`;
}

/**
 * @param {unknown} value
 * @param {string} path
 */
function sqlLiteral(value, path) {
	if (value === null || value === undefined) return 'NULL';
	if (typeof value === 'number') {
		if (!Number.isSafeInteger(value)) {
			throw new MigrationError('sql-value-invalid', `Non-integer numeric value at ${path}.`);
		}
		return String(value);
	}
	if (typeof value === 'boolean') return value ? '1' : '0';
	if (typeof value !== 'string') {
		throw new MigrationError('sql-value-invalid', `Unsupported value type at ${path}.`);
	}
	if (value.includes('\u0000')) {
		throw new MigrationError('sql-value-invalid', `NUL character at ${path}.`);
	}
	return `'${value.replaceAll("'", "''")}'`;
}

/**
 * Write the bundle and report to a new or empty directory. Files are created
 * with owner-only permissions. Existing files are never overwritten.
 *
 * @param {{sql: string, sha256: string, counts: Record<string, number>, tableOrder: string[]}} bundle
 * @param {{report: Record<string, unknown>, outputDir: string}} options
 */
export async function writeSqlBundle(bundle, options) {
	const outputDir = resolve(options.outputDir);
	await mkdir(outputDir, { recursive: true, mode: 0o700 });

	const dataPath = join(outputDir, 'data.sql');
	const manifestPath = join(outputDir, 'manifest.json');
	const reportPath = join(outputDir, 'report.json');
	for (const path of [dataPath, manifestPath, reportPath]) {
		if (await fileExists(path)) {
			throw new MigrationError(
				'output-exists',
				`Refusing to overwrite an existing output file: ${path}`
			);
		}
	}

	const manifest = {
		tool: 'scripts/migrate-firestore',
		formatVersion: 1,
		dataSha256: bundle.sha256,
		tableOrder: bundle.tableOrder,
		counts: bundle.counts,
		sourceSha256: options.report.source?.sha256 ?? null
	};

	await writeFile(dataPath, bundle.sql, { mode: 0o600 });
	await writeFile(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`, { mode: 0o600 });
	await writeFile(reportPath, `${JSON.stringify(options.report, null, 2)}\n`, { mode: 0o600 });

	return { dataPath, manifestPath, reportPath, manifest };
}

/** @param {string} path */
async function fileExists(path) {
	try {
		await (await import('node:fs/promises')).access(path);
		return true;
	} catch {
		return false;
	}
}
