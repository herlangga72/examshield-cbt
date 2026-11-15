/**
 * Build a deterministic, redacted migration report.
 *
 * The report never contains password hashes, field values, webhook URLs, form
 * URLs, or document contents. It exposes paths, counts, codes, and messages so
 * an operator can decide whether to proceed, without turning the report itself
 * into a credential artifact.
 */

import { TOOL_VERSION } from './constants.mjs';

/**
 * @param {{
 *   snapshot: import('./snapshot.mjs').Snapshot,
 *   plan: ReturnType<import('./transform.mjs').transformSnapshot>,
 *   mode: 'dry-run' | 'apply',
 *   apply?: Record<string, unknown> | null,
 *   sql?: {sha256: string} | null
 * }} input
 */
export function buildReport(input) {
	const { snapshot, plan, mode } = input;
	const passwordPaths = {
		compatible: [],
		incompatible: []
	};
	for (const issue of plan.issues) {
		if (issue.code.startsWith('password-hash-')) passwordPaths.incompatible.push(issue.path);
	}
	for (const document of snapshot.documents.accounts) {
		const hash = document.data.passwordHash;
		if (typeof hash === 'string' && hash.startsWith('$argon2id$v=19$m=19456,t=2,p=1$')) {
			passwordPaths.compatible.push(`${document.path}.passwordHash`);
		}
	}

	const metadata = {};
	for (const key of ['formatVersion', 'exportedAt', 'projectId']) {
		if (snapshot.metadata[key] !== undefined) metadata[key] = snapshot.metadata[key];
	}

	return {
		tool: {
			name: 'scripts/migrate-firestore',
			version: TOOL_VERSION,
			networkAccess: false
		},
		mode,
		source: {
			path: snapshot.sourcePath,
			format: snapshot.sourceFormat,
			sha256: snapshot.sha256,
			bytes: snapshot.bytes,
			metadata
		},
		collections: plan.counts,
		target: {
			accounts: plan.rows.accounts.length,
			exams: plan.rows.exams.length,
			attempts: plan.rows.attempts.length,
			logs: plan.rows.logs.length,
			settings: plan.rows.settings.length
		},
		passwordHashes: {
			compatibleCount: passwordPaths.compatible.length,
			incompatibleCount: passwordPaths.incompatible.length,
			incompatiblePaths: passwordPaths.incompatible
		},
		errors: plan.errors,
		warnings: plan.warnings,
		canApply: plan.errors.length === 0,
		sql: input.sql ? { sha256: input.sql.sha256 } : null,
		apply: input.apply ?? null
	};
}
