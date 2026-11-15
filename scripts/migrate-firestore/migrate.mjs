#!/usr/bin/env node
/**
 * Offline Firestore -> Turso migration planner and guarded local rehearsal.
 *
 * Default mode is a dry run: read a local snapshot, validate every document,
 * print a redacted summary, and optionally emit a reviewed SQL bundle. It never
 * connects to Firestore, Turso, Firebase, Cloud Run, or Secret Manager and never
 * reads `.env` or credentials.
 *
 * Apply mode only creates a brand-new local SQLite file:
 *   --apply --target ./rehearsal.db --confirm APPLY_OFFLINE_REHEARSAL
 */

import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { APPLY_CONFIRMATION, TOOL_VERSION } from './lib/constants.mjs';
import { MigrationError, errorMessage } from './lib/errors.mjs';
import { applyToLocalSqlite } from './lib/apply.mjs';
import { buildReport } from './lib/report.mjs';
import { loadSnapshot } from './lib/snapshot.mjs';
import { buildSqlBundle, writeSqlBundle } from './lib/sql.mjs';
import { transformSnapshot } from './lib/transform.mjs';

const USAGE = `ExamShield offline Firestore -> Turso migration planner (v${TOOL_VERSION})

Usage:
  node scripts/migrate-firestore/migrate.mjs --input <snapshot.json|dir> [options]

Dry-run options (default):
  --sql-out <dir>                 Write data.sql, manifest.json, report.json
                                  to a new directory (owner-only permissions).
  --allow-dropped-fields          Downgrade unknown fields/collections from
                                  blocking errors to explicit warnings.
  --fill-missing-timestamps <iso> Fill absent required timestamps with one
                                  explicit UTC ISO instant (recorded as a warning).
  --strict-relationships          Treat logs for absent attempts as blocking.
  --json                          Print the redacted report as JSON.
  --quiet                         Print only the exit result and report path.

Guarded local rehearsal (never remote):
  --apply                         Apply to a new local SQLite file.
  --target <new-file>             Destination; must not exist.
  --confirm ${APPLY_CONFIRMATION}
                                  Required confirmation phrase.
  --migrations <dir>              Target migrations directory
                                  (default: backend/migrations).

Safety:
  * No network access, no Firestore/Turso credentials, no .env reads.
  * The default mode never writes to a database.
  * Apply refuses URLs, existing files, symlinks, .env paths, and invalid plans.
  * data.sql contains password hashes; keep it owner-only and never commit it.
`;

/** @param {string[]} argv */
export function parseArgs(argv) {
	const options = {
		input: null,
		sqlOut: null,
		allowDroppedFields: false,
		fillMissingTimestamps: null,
		strictRelationships: false,
		apply: false,
		target: null,
		confirm: null,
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
			case '--sql-out':
				options.sqlOut = next();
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
			case '--apply':
				options.apply = true;
				break;
			case '--target':
				options.target = next();
				break;
			case '--confirm':
				options.confirm = next();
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
 * @param {string[]} [argv]
 * @returns {Promise<number>} process exit code
 */
export async function main(argv = process.argv.slice(2)) {
	let options;
	try {
		options = parseArgs(argv);
	} catch (error) {
		console.error(`${errorMessage(error)}\n\n${USAGE}`);
		return 2;
	}
	if (options.help) {
		console.log(USAGE);
		return 0;
	}
	if (!options.input) {
		console.error(`--input is required.\n\n${USAGE}`);
		return 2;
	}
	if (options.apply && (!options.target || !options.confirm)) {
		console.error(`Apply requires --target and --confirm ${APPLY_CONFIRMATION}.`);
		return 2;
	}
	if (!options.apply && (options.target || options.confirm)) {
		console.error('--target/--confirm are only valid with --apply.');
		return 2;
	}

	try {
		const snapshot = await loadSnapshot(resolve(options.input));
		const plan = transformSnapshot(snapshot, {
			allowDroppedFields: options.allowDroppedFields,
			fillMissingTimestamps: options.fillMissingTimestamps,
			strictRelationships: options.strictRelationships
		});

		let applyResult = null;
		let bundle = null;
		const mode = options.apply ? 'apply' : 'dry-run';

		if (options.apply && plan.errors.length === 0) {
			const target = resolve(options.target);
			if (target === resolve(options.input)) {
				throw new MigrationError('apply-target-invalid', 'Refusing to apply over the input snapshot.');
			}
			applyResult = await applyToLocalSqlite({
				plan,
				targetPath: options.target,
				migrationsDir: resolve(options.migrations),
				confirmation: options.confirm
			});
		} else if (plan.errors.length === 0) {
			bundle = buildSqlBundle(plan);
		}

		const report = buildReport({
			snapshot,
			plan,
			mode,
			apply: applyResult,
			sql: bundle ? { sha256: bundle.sha256 } : applyResult ? { sha256: applyResult.dataSha256 } : null
		});

		let written = null;
		if (options.sqlOut && plan.errors.length === 0) {
			written = await writeSqlBundle(bundle ?? buildSqlBundle(plan), {
				report,
				outputDir: options.sqlOut
			});
		}

		if (options.json) {
			console.log(JSON.stringify(report, null, 2));
		} else if (!options.quiet || plan.errors.length > 0) {
			printSummary(report, written, applyResult);
		} else if (written) {
			console.log(`Report: ${written.reportPath}`);
		}

		if (plan.errors.length > 0) return 1;
		return 0;
	} catch (error) {
		if (error instanceof MigrationError) {
			console.error(`Migration failed [${error.code}]: ${error.message}`);
			if (error.details?.path) console.error(`Path: ${error.details.path}`);
			return error.code === 'plan-has-errors' || error.code === 'input-invalid-json' ? 1 : 3;
		}
		console.error(`Migration failed: ${errorMessage(error)}`);
		return 3;
	}
}

/**
 * @param {ReturnType<typeof buildReport>} report
 * @param {{reportPath: string, dataPath: string, manifestPath: string} | null} written
 * @param {Record<string, unknown> | null} applyResult
 */
function printSummary(report, written, applyResult) {
	const lines = [];
	lines.push(`ExamShield offline migration (${report.mode})`);
	lines.push(`Source: ${report.source.path}`);
	lines.push(`Source format: ${report.source.format}; sha256: ${report.source.sha256}`);
	lines.push(
		`Rows planned: accounts=${report.target.accounts}, exams=${report.target.exams}, attempts=${report.target.attempts}, logs=${report.target.logs}, settings=${report.target.settings}`
	);
	lines.push(
		`Password hashes: compatible=${report.passwordHashes.compatibleCount}, incompatible=${report.passwordHashes.incompatibleCount}`
	);
	lines.push(`Errors: ${report.errors.length}; warnings: ${report.warnings.length}`);
	if (report.errors.length > 0) {
		lines.push('Blocking issues:');
		for (const issue of report.errors.slice(0, 50)) {
			lines.push(`  [${issue.code}] ${issue.path}: ${issue.message}`);
		}
		if (report.errors.length > 50) lines.push(`  ... ${report.errors.length - 50} more`);
	}
	if (report.warnings.length > 0) {
		const byCode = new Map();
		for (const issue of report.warnings) {
			byCode.set(issue.code, (byCode.get(issue.code) ?? 0) + 1);
		}
		lines.push(
			`Warnings by code: ${[...byCode.entries()].map(([code, count]) => `${code}=${count}`).join(', ')}`
		);
	}
	if (written) {
		lines.push(`SQL bundle: ${written.dataPath}`);
		lines.push(`Manifest: ${written.manifestPath}`);
		lines.push(`Report: ${written.reportPath}`);
	}
	if (applyResult) {
		lines.push(`Applied rehearsal database: ${applyResult.target}`);
		lines.push(
			`Verified counts: ${Object.entries(applyResult.counts)
				.map(([table, count]) => `${table}=${count}`)
				.join(', ')}`
		);
	}
	if (report.canApply) {
		lines.push('Result: plan is valid for a separately authorized apply.');
	} else {
		lines.push('Result: BLOCKED. Fix every error before generating or applying SQL.');
	}
	console.log(lines.join('\n'));
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
	main().then((code) => {
		process.exitCode = code;
	});
}
