/**
 * Validate a local Firestore snapshot and transform it into target rows.
 *
 * This module is pure: it performs no I/O and never mutates its input. Every
 * field that cannot be mapped safely becomes an `error` issue; the caller must
 * refuse to apply a plan that contains any error. Warnings document deliberate,
 * lossless-or-explicitly-accepted transformations (for example normalising a
 * username or retaining an orphaned audit row).
 */

import {
	ACCOUNT_ROLES,
	ARGON2ID_PHC,
	ATTEMPT_STATUSES,
	DOCUMENT_COLLECTIONS,
	LOG_KINDS,
	SETTINGS_DOCUMENT_ID
} from './constants.mjs';
import { parseTimestamp } from './time.mjs';

const ACCOUNT_FIELDS = new Set([
	'username',
	'passwordHash',
	'role',
	'active',
	'sessionVersion',
	'createdAt',
	'updatedAt'
]);
const EXAM_FIELDS = new Set([
	'subject',
	'date',
	'startTime',
	'endTime',
	'duration',
	'pin',
	'url',
	'usesGlobalUrl',
	'usesEnvUrl',
	'createdAt',
	'updatedAt'
]);
const ATTEMPT_FIELDS = new Set([
	'examId',
	'subject',
	'studentName',
	'nisn',
	'clientId',
	'status',
	'startedAt',
	'deadline',
	'violations',
	'strikes',
	'unlockCount',
	'unlockCode',
	'unlockCodeUpdatedAt',
	'lastUnlockAt',
	'resumeCount',
	'lastResumeAt',
	'lastViolationAt',
	'lastViolationReason',
	'endedAt',
	'exitReason',
	'extensionCount',
	'extendedMs',
	'lastExtendedAt',
	'lastExtensionReason',
	'resumeAfterExtension',
	'createdAt',
	'updatedAt'
]);
const LOG_FIELDS = new Set([
	'attemptId',
	'kind',
	'violationType',
	'reason',
	'totalViolations',
	'studentName',
	'nisn',
	'subject',
	'timestamp',
	'createdAt',
	'detail'
]);
const SETTINGS_FIELDS = new Set(['googleFormUrl', 'webhookUrl', 'initialized', 'updatedAt']);

const USERNAME_PATTERN = /^[a-z0-9][a-z0-9._-]{2,31}$/;
const DATE_PATTERN = /^\d{4}-\d{2}-\d{2}$/;
const TIME_PATTERN = /^\d{2}:\d{2}$/;
const PIN_PATTERN = /^\d{4,6}$/;
const UNLOCK_CODE_PATTERN = /^\d{6}$/;

/**
 * @typedef {{
 *   allowDroppedFields?: boolean,
 *   fillMissingTimestamps?: string | null,
 *   strictRelationships?: boolean
 * }} TransformOptions
 */

/**
 * @param {import('./snapshot.mjs').Snapshot} snapshot
 * @param {TransformOptions} [options]
 */
export function transformSnapshot(snapshot, options = {}) {
	const context = createContext(options);
	incorporateLoaderIssues(snapshot, context);
	const rows = {
		accounts: transformAccounts(snapshot, context),
		exams: transformExams(snapshot, context),
		attempts: transformAttempts(snapshot, context),
		logs: transformLogs(snapshot, context),
		settings: transformSettings(snapshot, context)
	};

	checkCollectionCollisions(snapshot, context);
	checkRelationships(rows, context);

	return {
		rows,
		issues: context.issues,
		errors: context.issues.filter((issue) => issue.severity === 'error'),
		warnings: context.issues.filter((issue) => issue.severity === 'warning'),
		counts: Object.fromEntries(
			Object.entries(rows).map(([name, collection]) => [
				name,
				{
					source: name === 'settings' ? snapshot.settings.length : snapshot.documents[name].length,
					accepted: collection.length
				}
			])
		)
	};
}

/**
 * Loader warnings about ignored input are data-loss risks, so they block the
 * default plan. Credential material always blocks. `--allow-dropped-fields`
 * turns the data-loss warnings into explicit warnings only.
 * @param {import('./snapshot.mjs').Snapshot} snapshot
 * @param {ReturnType<typeof createContext>} context
 */
function incorporateLoaderIssues(snapshot, context) {
	for (const issue of snapshot.securityIssues) {
		context.error(issue.code, issue.path, issue.message);
	}
	for (const warning of snapshot.warnings) {
		const dataLoss =
			warning.code === 'unknown-top-level-key' ||
			warning.code === 'unknown-collection' ||
			warning.code === 'document-without-collection' ||
			warning.code === 'unrecognised-input-file' ||
			warning.code === 'document-not-object' ||
			warning.code === 'document-id-missing';
		if (!dataLoss) {
			context.warn(warning.code, warning.path, warning.message);
			continue;
		}
		if (context.options.allowDroppedFields) {
			context.warn(warning.code, warning.path, warning.message);
		} else {
			context.error(warning.code, warning.path, warning.message);
		}
	}
}

/**
 * @param {TransformOptions} options
 */
function createContext(options) {
	/** @type {{severity:'error'|'warning'|'info', code:string, path:string, message:string, fields?:string[]}[]} */
	const issues = [];
	return {
		options,
		issues,
		/** @param {string} code @param {string} path @param {string} message @param {string[]} [fields] */
		error(code, path, message, fields) {
			issues.push({ severity: 'error', code, path, message, ...(fields ? { fields } : {}) });
		},
		/** @param {string} code @param {string} path @param {string} message @param {string[]} [fields] */
		warn(code, path, message, fields) {
			issues.push({ severity: 'warning', code, path, message, ...(fields ? { fields } : {}) });
		},
		/** @param {string} prefix */
		hasErrorPrefix(prefix) {
			return issues.some(
				(issue) =>
					issue.severity === 'error' &&
					(issue.path === prefix || issue.path.startsWith(`${prefix}.`) || issue.path.startsWith(`${prefix}[`))
			);
		}
	};
}

/** @param {import('./snapshot.mjs').Snapshot} snapshot @param {ReturnType<typeof createContext>} context */
function transformAccounts(snapshot, context) {
	const rows = [];
	for (const document of snapshot.documents.accounts) {
		const path = document.path;
		checkInlineId(document, context);
		checkFields(document.data, ACCOUNT_FIELDS, path, context);

		const rawUsername = requiredString(document.data, 'username', path, context, { min: 1, max: 128 });
		const normalized = rawUsername === null ? null : rawUsername.trim().toLowerCase();
		if (rawUsername !== null) {
			if (normalized !== rawUsername) {
				context.warn(
					'username-normalized',
					`${path}.username`,
					'The stored username was trimmed/lowercased to match the target unique index and legacy login normalization.'
				);
			}
			if (!USERNAME_PATTERN.test(normalized ?? '')) {
				context.error(
					'username-invalid',
					`${path}.username`,
					'Username must be 3-32 characters of lowercase letters, digits, dot, underscore, or hyphen and start alphanumeric.'
				);
			}
		}

		const passwordHash = requiredString(document.data, 'passwordHash', path, context, { min: 1, max: 4096 });
		if (passwordHash !== null) validatePasswordHash(passwordHash, `${path}.passwordHash`, context);

		const role = requiredString(document.data, 'role', path, context, { min: 1, max: 32 });
		if (role !== null && !ACCOUNT_ROLES.has(role)) {
			context.error('role-invalid', `${path}.role`, 'Role must be teacher or superadmin.');
		}

		const active = optionalBoolean(document.data.active, true, `${path}.active`, context);
		const sessionVersion = optionalInteger(document.data.sessionVersion, 0, {
			min: 0,
			path: `${path}.sessionVersion`,
			context
		});
		const createdAt = mapTimestamp(document.data.createdAt, {
			path: `${path}.createdAt`,
			context,
			required: true,
			metaValues: [document.meta.createTime]
		});
		const updatedAt = mapTimestamp(document.data.updatedAt, {
			path: `${path}.updatedAt`,
			context,
			required: true,
			metaValues: [document.meta.updateTime, document.meta.createTime]
		});

		if (context.hasErrorPrefix(path)) continue;
		rows.push({
			id: document.id,
			username: normalized,
			password_hash: passwordHash,
			role,
			active: active ? 1 : 0,
			session_version: sessionVersion,
			created_at: createdAt,
			updated_at: updatedAt
		});
	}
	return rows;
}

/** @param {import('./snapshot.mjs').Snapshot} snapshot @param {ReturnType<typeof createContext>} context */
function transformExams(snapshot, context) {
	const rows = [];
	for (const document of snapshot.documents.exams) {
		const path = document.path;
		checkInlineId(document, context);
		checkFields(document.data, EXAM_FIELDS, path, context);
		if (document.data.usesEnvUrl !== undefined) {
			context.warn(
				'legacy-field-mapped',
				`${path}.usesEnvUrl`,
				'usesEnvUrl was mapped to uses_global_url, matching the legacy examFromDoc fallback.'
			);
		}

		const subject = requiredString(document.data, 'subject', path, context, { min: 1, max: 120 });
		const date = requiredString(document.data, 'date', path, context, { min: 10, max: 10 });
		if (date !== null && !DATE_PATTERN.test(date)) {
			context.error('exam-date-invalid', `${path}.date`, 'Exam date must be YYYY-MM-DD.');
		}
		const startTime = requiredString(document.data, 'startTime', path, context, { min: 5, max: 5 });
		const endTime = requiredString(document.data, 'endTime', path, context, { min: 5, max: 5 });
		for (const [field, value] of [
			['startTime', startTime],
			['endTime', endTime]
		]) {
			if (value !== null && !TIME_PATTERN.test(value)) {
				context.error('exam-time-invalid', `${path}.${field}`, 'Exam time must be HH:MM.');
			} else if (value !== null && semanticallyInvalidTime(value)) {
				// The target schema intentionally stores the legacy string shape;
				// semantic range checks live in application validation.
				context.warn(
					'exam-time-semantically-invalid',
					`${path}.${field}`,
					'Exam time is outside 00:00-23:59; the target schema accepts it, matching the captured legacy contract.'
				);
			}
		}
		const duration = requiredInteger(document.data, 'duration', path, context, { min: 1, max: 600 });
		const pin = requiredString(document.data, 'pin', path, context, { min: 4, max: 6 });
		if (pin !== null && !PIN_PATTERN.test(pin)) {
			context.error('exam-pin-invalid', `${path}.pin`, 'Exam PIN must be 4-6 digits.');
		}
		const url = optionalString(document.data.url, '', `${path}.url`, context, { max: 2048 });
		const usesGlobalRaw =
			document.data.usesGlobalUrl !== undefined
				? document.data.usesGlobalUrl
				: document.data.usesEnvUrl !== undefined
					? document.data.usesEnvUrl
					: !url;
		const usesGlobalUrl = optionalBoolean(usesGlobalRaw, !url, `${path}.usesGlobalUrl`, context);
		if (url === '') {
			if (!usesGlobalUrl) {
				context.error(
					'exam-url-policy-conflict',
					`${path}.usesGlobalUrl`,
					'An empty exam URL must use the global URL (uses_global_url = 1) in the target schema.'
				);
			}
		} else if (usesGlobalUrl) {
			context.error(
				'exam-url-policy-conflict',
				`${path}.usesGlobalUrl`,
				'A non-empty exam URL must set uses_global_url = 0 in the target schema.'
			);
		}

		const createdAt = mapTimestamp(document.data.createdAt, {
			path: `${path}.createdAt`,
			context,
			required: true,
			metaValues: [document.meta.createTime]
		});
		const updatedAt = mapTimestamp(document.data.updatedAt, {
			path: `${path}.updatedAt`,
			context,
			required: true,
			metaValues: [document.meta.updateTime, document.meta.createTime]
		});

		if (context.hasErrorPrefix(path)) continue;
		rows.push({
			id: document.id,
			subject,
			date,
			start_time: startTime,
			end_time: endTime,
			duration,
			pin,
			url,
			uses_global_url: usesGlobalUrl ? 1 : 0,
			created_at: createdAt,
			updated_at: updatedAt
		});
	}
	return rows;
}

/** @param {import('./snapshot.mjs').Snapshot} snapshot @param {ReturnType<typeof createContext>} context */
function transformAttempts(snapshot, context) {
	const rows = [];
	for (const document of snapshot.documents.attempts) {
		const path = document.path;
		checkInlineId(document, context);
		checkFields(document.data, ATTEMPT_FIELDS, path, context);

		const examId = requiredString(document.data, 'examId', path, context, { min: 1, max: 200 });
		const subject = requiredString(document.data, 'subject', path, context, { min: 1, max: 120 });
		const studentName = requiredString(document.data, 'studentName', path, context, { min: 1, max: 120 });
		const nisn = requiredString(document.data, 'nisn', path, context, { min: 1, max: 40 });
		const clientId = requiredString(document.data, 'clientId', path, context, { min: 8, max: 80 });
		const status = requiredString(document.data, 'status', path, context, { min: 1, max: 16 });
		if (status !== null && !ATTEMPT_STATUSES.has(status)) {
			context.error('attempt-status-invalid', `${path}.status`, 'Attempt status must be active, finished, or expired.');
		}

		const deadline = requiredInteger(document.data, 'deadline', path, context, { min: 1 });
		const violations = optionalInteger(document.data.violations, 0, {
			min: 0,
			path: `${path}.violations`,
			context,
			missingCode: 'attempt-counter-defaulted'
		});
		const strikes = optionalInteger(document.data.strikes, 0, {
			min: 0,
			path: `${path}.strikes`,
			context,
			missingCode: 'attempt-counter-defaulted'
		});
		const unlockCount = optionalInteger(document.data.unlockCount, 0, {
			min: 0,
			path: `${path}.unlockCount`,
			context,
			missingCode: 'attempt-counter-defaulted'
		});
		const resumeCount = optionalInteger(document.data.resumeCount, 0, {
			min: 0,
			path: `${path}.resumeCount`,
			context,
			missingCode: 'attempt-counter-defaulted'
		});
		const extensionCount = optionalInteger(document.data.extensionCount, 0, {
			min: 0,
			path: `${path}.extensionCount`,
			context,
			missingCode: 'attempt-counter-defaulted'
		});
		const extendedMs = optionalInteger(document.data.extendedMs, 0, {
			min: 0,
			path: `${path}.extendedMs`,
			context,
			missingCode: 'attempt-counter-defaulted'
		});
		const resumeAfterExtension = optionalBoolean(
			document.data.resumeAfterExtension,
			false,
			`${path}.resumeAfterExtension`,
			context
		);

		const unlockCode = optionalUnlockCode(document.data.unlockCode, `${path}.unlockCode`, context);
		const startedAt = mapTimestamp(document.data.startedAt, {
			path: `${path}.startedAt`,
			context,
			required: true,
			metaValues: [document.meta.createTime]
		});
		const createdAt = mapTimestamp(document.data.createdAt, {
			path: `${path}.createdAt`,
			context,
			required: true,
			metaValues: [document.meta.createTime]
		});
		const updatedAt = mapTimestamp(document.data.updatedAt, {
			path: `${path}.updatedAt`,
			context,
			required: true,
			metaValues: [document.meta.updateTime, document.meta.createTime]
		});
		const lastResumeAt = mapTimestamp(document.data.lastResumeAt, {
			path: `${path}.lastResumeAt`,
			context,
			required: true,
			fallback: document.data.startedAt,
			fallbackCode: 'attempt-last-resume-defaulted'
		});
		const endedAt = mapTimestamp(document.data.endedAt, {
			path: `${path}.endedAt`,
			context,
			required: false
		});
		if (status === 'active' && endedAt !== null) {
			context.error(
				'attempt-active-with-ended-at',
				`${path}.endedAt`,
				'An active attempt cannot have ended_at in the target schema.'
			);
		}
		const unlockCodeUpdatedAt = mapTimestamp(document.data.unlockCodeUpdatedAt, {
			path: `${path}.unlockCodeUpdatedAt`,
			context,
			required: false
		});
		const lastUnlockAt = mapTimestamp(document.data.lastUnlockAt, {
			path: `${path}.lastUnlockAt`,
			context,
			required: false
		});
		const lastViolationAt = mapTimestamp(document.data.lastViolationAt, {
			path: `${path}.lastViolationAt`,
			context,
			required: false
		});
		const lastViolationReason = optionalString(
			document.data.lastViolationReason,
			null,
			`${path}.lastViolationReason`,
			context,
			{ max: 200 }
		);
		const exitReason = optionalString(document.data.exitReason, null, `${path}.exitReason`, context, {
			max: 200
		});
		const lastExtendedAt = mapTimestamp(document.data.lastExtendedAt, {
			path: `${path}.lastExtendedAt`,
			context,
			required: false
		});
		const lastExtensionReason = optionalString(
			document.data.lastExtensionReason,
			null,
			`${path}.lastExtensionReason`,
			context,
			{ max: 200 }
		);

		if (context.hasErrorPrefix(path)) continue;
		rows.push({
			id: document.id,
			exam_id: examId,
			subject,
			student_name: studentName,
			nisn,
			client_id: clientId,
			status,
			started_at: startedAt,
			deadline,
			violations,
			strikes,
			unlock_count: unlockCount,
			unlock_code: unlockCode,
			unlock_code_updated_at: unlockCodeUpdatedAt,
			last_unlock_at: lastUnlockAt,
			resume_count: resumeCount,
			last_resume_at: lastResumeAt,
			last_violation_at: lastViolationAt,
			last_violation_reason: lastViolationReason,
			ended_at: endedAt,
			exit_reason: exitReason,
			extension_count: extensionCount,
			extended_ms: extendedMs,
			last_extended_at: lastExtendedAt,
			last_extension_reason: lastExtensionReason,
			resume_after_extension: resumeAfterExtension ? 1 : 0,
			created_at: createdAt,
			updated_at: updatedAt
		});
	}
	return rows;
}

/** @param {import('./snapshot.mjs').Snapshot} snapshot @param {ReturnType<typeof createContext>} context */
function transformLogs(snapshot, context) {
	const rows = [];
	for (const document of snapshot.documents.logs) {
		const path = document.path;
		checkInlineId(document, context);
		checkFields(document.data, LOG_FIELDS, path, context);
		if (document.data.detail !== undefined) {
			const message = 'The legacy optional `detail` field has no target column and would be dropped.';
			if (context.options.allowDroppedFields) {
				context.warn('field-not-migrated', `${path}.detail`, message);
			} else {
				context.error('field-not-migrated', `${path}.detail`, message);
			}
		}

		// Legacy audit documents predate `attemptId` and `kind`. Their absence is
		// preserved as SQL NULL; neither value is inferred from another field.
		const attemptId = optionalLogIdentifier(
			document.data.attemptId,
			`${path}.attemptId`,
			context,
			{ max: 200 }
		);
		const kind = optionalLogIdentifier(document.data.kind, `${path}.kind`, context, {
			max: 32
		});
		if (kind !== null && !LOG_KINDS.has(kind)) {
			context.error('log-kind-invalid', `${path}.kind`, 'Log kind is not one of the target audit kinds.');
		}
		const reasonValue =
			document.data.violationType !== undefined ? document.data.violationType : document.data.reason;
		const reason = requiredString({ value: reasonValue }, 'value', `${path}.violationType`, context, {
			min: 1,
			max: 512
		});
		if (
			document.data.violationType !== undefined &&
			document.data.reason !== undefined &&
			document.data.violationType !== document.data.reason
		) {
			context.warn(
				'log-reason-ambiguous',
				`${path}.reason`,
				'Both violationType and reason are present and differ; violationType was preserved as the target reason.'
			);
		}
		const totalViolations = requiredInteger(document.data, 'totalViolations', path, context, { min: 0 });
		const studentName = requiredString(document.data, 'studentName', path, context, { min: 1, max: 120 });
		const nisn = requiredString(document.data, 'nisn', path, context, { min: 1, max: 40 });
		const subject = requiredString(document.data, 'subject', path, context, { min: 1, max: 120 });
		const timestamp = requiredString(document.data, 'timestamp', path, context, { min: 1, max: 200 });
		const createdAt = mapTimestamp(document.data.createdAt, {
			path: `${path}.createdAt`,
			context,
			required: true,
			metaValues: [document.meta.createTime]
		});

		if (context.hasErrorPrefix(path)) continue;
		rows.push({
			id: document.id,
			attempt_id: attemptId,
			kind,
			reason,
			total_violations: totalViolations,
			student_name: studentName,
			nisn,
			subject,
			timestamp,
			created_at: createdAt
		});
	}
	return rows;
}

/** @param {import('./snapshot.mjs').Snapshot} snapshot @param {ReturnType<typeof createContext>} context */
function transformSettings(snapshot, context) {
	if (snapshot.settings.length === 0) {
		context.warn(
			'settings-document-missing',
			'settings',
			'No settings/portal document was present. The target repository serves defaults until a row is created.'
		);
		return [];
	}
	if (snapshot.settings.length > 1) {
		for (const document of snapshot.settings) {
			context.error(
				'duplicate-settings-document',
				document.path,
				'The migration expects exactly one settings/portal document.'
			);
		}
		return [];
	}
	const document = snapshot.settings[0];
	const path = document.path;
	checkInlineId(document, context);
	checkFields(document.data, SETTINGS_FIELDS, path, context);
	if (document.id !== SETTINGS_DOCUMENT_ID) {
		context.error(
			'settings-document-id-unsupported',
			path,
			'Settings must be stored at settings/portal; another document id cannot be mapped.'
		);
	}
	const googleFormUrl = optionalString(document.data.googleFormUrl, '', `${path}.googleFormUrl`, context, {
		max: 2048
	});
	const webhookUrl = optionalString(document.data.webhookUrl, '', `${path}.webhookUrl`, context, {
		max: 2048
	});
	if (googleFormUrl !== '' && !isHttpUrl(googleFormUrl)) {
		context.warn(
			'settings-url-not-http',
			`${path}.googleFormUrl`,
			'googleFormUrl is not an http(s) URL. It was preserved; the target schema does not enforce URL syntax.'
		);
	}
	if (webhookUrl !== '' && !isHttpUrl(webhookUrl)) {
		context.warn(
			'settings-url-not-http',
			`${path}.webhookUrl`,
			'webhookUrl is not an http(s) URL. It was preserved; the target schema does not enforce URL syntax.'
		);
	}
	const initialized = optionalBoolean(document.data.initialized, true, `${path}.initialized`, context);
	const updatedAt = mapTimestamp(document.data.updatedAt, {
		path: `${path}.updatedAt`,
		context,
		required: true,
		metaValues: [document.meta.updateTime, document.meta.createTime]
	});
	if (updatedAt !== null) {
		context.warn(
			'settings-created-at-derived',
			`${path}.createdAt`,
			'Firestore settings has no createdAt field; the target created_at uses updatedAt.'
		);
	}
	if (context.hasErrorPrefix(path)) return [];
	return [
		{
			id: SETTINGS_DOCUMENT_ID,
			google_form_url: googleFormUrl,
			webhook_url: webhookUrl,
			initialized: initialized ? 1 : 0,
			created_at: updatedAt,
			updated_at: updatedAt
		}
	];
}

// ---------------------------------------------------------------------------
// Collision and relationship checks
// ---------------------------------------------------------------------------

/**
 * @param {import('./snapshot.mjs').Snapshot} snapshot
 * @param {ReturnType<typeof createContext>} context
 */
function checkCollectionCollisions(snapshot, context) {
	/** @type {Record<string, string>} */
	const usernames = {};
	for (const collection of DOCUMENT_COLLECTIONS) {
		const seen = new Map();
		for (const document of snapshot.documents[collection]) {
			const previous = seen.get(document.id);
			if (previous) {
				context.error(
					'duplicate-document-id',
					document.path,
					`Document id also appears at ${previous}. Refusing to overwrite one row with another.`
				);
			} else {
				seen.set(document.id, document.path);
			}
			if (collection === 'accounts') {
				const username = String(document.data.username ?? '')
					.trim()
					.toLowerCase();
				if (username !== '') {
					if (usernames[username] && usernames[username] !== document.path) {
						context.error(
							'duplicate-username',
							`${document.path}.username`,
							'Username collides with another account after trim/lowercase normalization.'
						);
					} else {
						usernames[username] = document.path;
					}
				}
			}
		}
	}
}

/**
 * @param {{accounts: any[], exams: any[], attempts: any[], logs: any[], settings: any[]}} rows
 * @param {ReturnType<typeof createContext>} context
 */
function checkRelationships(rows, context) {
	const examIds = new Set(rows.exams.map((row) => row.id));
	const attemptsById = new Map(rows.attempts.map((row) => [row.id, row]));
	for (const attempt of rows.attempts) {
		if (!examIds.has(attempt.exam_id)) {
			context.warn(
				'orphan-attempt-exam',
				`attempts/${attempt.id}.examId`,
				'The referenced exam is absent. The attempt is retained because exam deletion must not erase attempt history.'
			);
		}
	}
	for (const log of rows.logs) {
		if (log.attempt_id === null) continue;
		const attempt = attemptsById.get(log.attempt_id);
		if (!attempt) {
			const message =
				'The referenced attempt is absent. The audit row is retained to avoid silently discarding history.';
			if (context.options.strictRelationships) {
				context.error('orphan-log-attempt', `logs/${log.id}.attemptId`, message);
			} else {
				context.warn('orphan-log-attempt', `logs/${log.id}.attemptId`, message);
			}
			continue;
		}
		if (
			attempt.student_name !== log.student_name ||
			attempt.nisn !== log.nisn ||
			attempt.subject !== log.subject
		) {
			context.warn(
				'log-snapshot-mismatch',
				`logs/${log.id}`,
				'Log snapshot fields differ from the current attempt. The log snapshot is preserved as audit evidence.'
			);
		}
	}
}

// ---------------------------------------------------------------------------
// Field helpers
// ---------------------------------------------------------------------------

/** @param {import('./snapshot.mjs').SnapshotDocument} document @param {ReturnType<typeof createContext>} context */
function checkInlineId(document, context) {
	if (typeof document.meta.inlineId === 'string' && document.meta.inlineId !== document.id) {
		context.error(
			'document-id-mismatch',
			document.path,
			'The inline id field differs from the document id; the tool will not choose one silently.'
		);
	}
}

/**
 * Optional log identifier. Missing/null is preserved as `null`; a present
 * value must be a non-empty string within the target column bound.
 *
 * @param {unknown} value
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 * @param {{max:number}} bounds
 * @returns {string | null}
 */
function optionalLogIdentifier(value, path, context, bounds) {
	if (value === undefined || value === null) return null;
	if (typeof value !== 'string') {
		context.error('invalid-type', path, 'Field must be a string.');
		return null;
	}
	const length = Array.from(value).length;
	if (length < 1) {
		context.error('invalid-length', path, 'Field must be at least 1 characters.');
		return null;
	}
	if (length > bounds.max) {
		context.error('invalid-length', path, `Field must be at most ${bounds.max} characters.`);
		return null;
	}
	if (value.includes('\u0000')) {
		context.error('invalid-character', path, 'Field contains a NUL character.');
		return null;
	}
	return value;
}

/**
 * @param {Record<string, unknown>} data
 * @param {Set<string>} allowed
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 */
function checkFields(data, allowed, path, context) {
	const unknown = Object.keys(data).filter((key) => !allowed.has(key));
	if (unknown.length === 0) return;
	const message = 'Fields have no target column and would be dropped.';
	if (context.options.allowDroppedFields) {
		context.warn('unknown-field', path, message, unknown.sort());
	} else {
		context.error('unknown-field', path, message, unknown.sort());
	}
}

/**
 * @param {Record<string, unknown>} data
 * @param {string} field
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 * @param {{min?:number,max?:number}} [bounds]
 * @returns {string | null}
 */
function requiredString(data, field, path, context, bounds = {}) {
	const value = data[field];
	if (value === undefined || value === null) {
		context.error('missing-field', `${path}.${field}`, 'Required field is missing.');
		return null;
	}
	if (typeof value !== 'string') {
		context.error('invalid-type', `${path}.${field}`, 'Field must be a string.');
		return null;
	}
	const length = Array.from(value).length;
	if (bounds.min !== undefined && length < bounds.min) {
		context.error('invalid-length', `${path}.${field}`, `Field must be at least ${bounds.min} characters.`);
		return null;
	}
	if (bounds.max !== undefined && length > bounds.max) {
		context.error('invalid-length', `${path}.${field}`, `Field must be at most ${bounds.max} characters.`);
		return null;
	}
	if (value.includes('\u0000')) {
		context.error('invalid-character', `${path}.${field}`, 'Field contains a NUL character.');
		return null;
	}
	return value;
}

/**
 * @param {unknown} value
 * @param {string | null} defaultValue
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 * @param {{max?:number}} [bounds]
 * @returns {string | null}
 */
function optionalString(value, defaultValue, path, context, bounds = {}) {
	if (value === undefined || value === null) return defaultValue;
	if (typeof value !== 'string') {
		context.error('invalid-type', path, 'Field must be a string.');
		return defaultValue;
	}
	const length = Array.from(value).length;
	if (bounds.max !== undefined && length > bounds.max) {
		context.error('invalid-length', path, `Field must be at most ${bounds.max} characters.`);
		return defaultValue;
	}
	if (value.includes('\u0000')) {
		context.error('invalid-character', path, 'Field contains a NUL character.');
		return defaultValue;
	}
	return value;
}

/**
 * @param {Record<string, unknown>} data
 * @param {string} field
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 * @param {{min?:number,max?:number}} [bounds]
 * @returns {number | null}
 */
function requiredInteger(data, field, path, context, bounds = {}) {
	const value = data[field];
	if (value === undefined || value === null) {
		context.error('missing-field', `${path}.${field}`, 'Required field is missing.');
		return null;
	}
	return validateInteger(value, `${path}.${field}`, context, bounds, null);
}

/**
 * @param {unknown} value
 * @param {number} defaultValue
 * @param {{min?:number,max?:number,path:string,context:ReturnType<typeof createContext>,missingCode?:string}} options
 * @returns {number}
 */
function optionalInteger(value, defaultValue, options) {
	if (value === undefined || value === null) {
		if (options.missingCode) {
			options.context.warn(
				options.missingCode,
				options.path,
				'Field is missing; the target schema default was applied explicitly.'
			);
		}
		return defaultValue;
	}
	const parsed = validateInteger(value, options.path, options.context, options, null);
	return parsed === null ? defaultValue : parsed;
}

/**
 * @param {unknown} value
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 * @param {{min?:number,max?:number}} bounds
 * @param {number|null} fallback
 * @returns {number | null}
 */
function validateInteger(value, path, context, bounds, fallback) {
	if (typeof value !== 'number' || !Number.isSafeInteger(value)) {
		context.error('invalid-type', path, 'Field must be a safe integer.');
		return fallback;
	}
	if (bounds.min !== undefined && value < bounds.min) {
		context.error('invalid-range', path, `Field must be at least ${bounds.min}.`);
		return fallback;
	}
	if (bounds.max !== undefined && value > bounds.max) {
		context.error('invalid-range', path, `Field must be at most ${bounds.max}.`);
		return fallback;
	}
	return value;
}

/**
 * @param {unknown} value
 * @param {boolean} defaultValue
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 * @returns {boolean}
 */
function optionalBoolean(value, defaultValue, path, context) {
	if (value === undefined || value === null) return defaultValue;
	if (typeof value !== 'boolean') {
		context.error('invalid-type', path, 'Field must be a boolean.');
		return defaultValue;
	}
	return value;
}

/**
 * @param {unknown} value
 * @param {string} path
 * @param {ReturnType<typeof createContext>} context
 * @returns {string | null}
 */
function optionalUnlockCode(value, path, context) {
	if (value === undefined || value === null || value === '') return null;
	if (typeof value !== 'string') {
		context.error('invalid-type', path, 'Unlock code must be a string or null.');
		return null;
	}
	if (!UNLOCK_CODE_PATTERN.test(value)) {
		context.error('unlock-code-invalid', path, 'Unlock code must be exactly six digits.');
		return null;
	}
	return value;
}

/**
 * @param {unknown} value
 * @param {{path:string, context:ReturnType<typeof createContext>, required:boolean, metaValues?:unknown[], fallback?:unknown, fallbackCode?:string}} options
 * @returns {string | null}
 */
function mapTimestamp(value, options) {
	const { path, context, required } = options;
	let raw = value;
	let source = 'field';
	if (raw === undefined || raw === null) {
		for (const candidate of options.metaValues ?? []) {
			if (candidate !== undefined && candidate !== null) {
				raw = candidate;
				source = 'document-metadata';
				break;
			}
		}
	}
	if ((raw === undefined || raw === null) && options.fallback !== undefined) {
		raw = options.fallback;
		source = 'fallback';
		context.warn(
			options.fallbackCode ?? 'timestamp-defaulted',
			path,
			'Timestamp is missing; a deterministic source value was used instead.'
		);
	}
	if (raw === undefined || raw === null) {
		if (context.options.fillMissingTimestamps) {
			raw = context.options.fillMissingTimestamps;
			source = 'explicit-fill';
			context.warn(
				'timestamp-filled',
				path,
				'Timestamp is missing; the explicit --fill-missing-timestamps value was used.'
			);
		} else if (required) {
			context.error(
				'missing-timestamp',
				path,
				'Required timestamp is missing. Supply document metadata or pass --fill-missing-timestamps.'
			);
			return null;
		} else {
			return null;
		}
	}

	const parsed = parseTimestamp(raw);
	if (!parsed) {
		context.error(
			'invalid-timestamp',
			path,
			'Timestamp must be an ISO-8601 instant with timezone, a Firestore Timestamp object, or Unix milliseconds.'
		);
		return null;
	}
	if (parsed.precisionLoss) {
		context.warn(
			'timestamp-precision-truncated',
			path,
			'Sub-millisecond precision was truncated to the millisecond storage format.'
		);
	}
	if (source === 'document-metadata') {
		context.warn(
			'timestamp-from-document-metadata',
			path,
			'Application timestamp was missing; Firestore document create/update time was used.'
		);
	}
	return parsed.iso;
}

/** @param {string} hash @param {string} path @param {ReturnType<typeof createContext>} context */
function validatePasswordHash(hash, path, context) {
	if (ARGON2ID_PHC.test(hash)) return;
	const message =
		'Password hash is not the reviewed Argon2id PHC shape emitted by the legacy service. ' +
		'Password-hash compatibility for non-Argon2id or non-standard parameters is an external auth decision; ' +
		'the tool will not rewrite hashes.';
	if (hash.startsWith('$argon2id$')) {
		context.error('password-hash-parameters-unsupported', path, message);
	} else if (hash.startsWith('$argon2')) {
		context.error('password-hash-algorithm-incompatible', path, message);
	} else {
		context.error('password-hash-format-unsupported', path, message);
	}
}

/** @param {string} value */
function semanticallyInvalidTime(value) {
	const [hour, minute] = value.split(':').map(Number);
	return hour > 23 || minute > 59;
}

/** @param {string} value */
function isHttpUrl(value) {
	try {
		const url = new URL(value);
		return url.protocol === 'http:' || url.protocol === 'https:';
	} catch {
		return false;
	}
}
