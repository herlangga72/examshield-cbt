import assert from 'node:assert/strict';
import test from 'node:test';

import { transformSnapshot } from '../../../scripts/migrate-firestore/lib/transform.mjs';
import { buildReport } from '../../../scripts/migrate-firestore/lib/report.mjs';
import {
	account,
	attempt,
	exam,
	log,
	minimalSnapshot,
	readFixtureSnapshot,
	snapshotFromObject
} from './helpers.mjs';

/** @param {ReturnType<typeof transformSnapshot>} plan @param {string} code */
function hasCode(plan, code) {
	return plan.issues.some((issue) => issue.code === code);
}

test('the synthetic snapshot maps every collection without errors', async () => {
	const snapshot = await readFixtureSnapshot();
	const plan = transformSnapshot(snapshot);
	assert.deepEqual(
		plan.errors.map((issue) => issue.code),
		[]
	);
	assert.equal(plan.rows.accounts.length, 3);
	assert.equal(plan.rows.exams.length, 2);
	assert.equal(plan.rows.attempts.length, 2);
	assert.equal(plan.rows.logs.length, 2);
	assert.equal(plan.rows.settings.length, 1);

	const superadmin = plan.rows.accounts.find((row) => row.id === 'acc_superadmin');
	assert.equal(superadmin.username, 'superadmin');
	assert.equal(superadmin.role, 'superadmin');
	assert.equal(superadmin.active, 1);
	assert.match(superadmin.password_hash, /^\$argon2id\$v=19\$m=19456,t=2,p=1\$/);

	const customExam = plan.rows.exams.find((row) => row.id === 'exam_custom');
	assert.equal(customExam.uses_global_url, 0);
	assert.equal(customExam.created_at, '2026-11-11T09:00:00.000Z');
	assert.equal(customExam.updated_at, '2026-11-11T09:30:00.000Z');

	const active = plan.rows.attempts.find((row) => row.id === 'attempt_active');
	assert.equal(active.status, 'active');
	assert.equal(active.unlock_code, '123456');
	assert.equal(active.resume_after_extension, 0);
	assert.equal(active.ended_at, null);
	assert.equal(active.last_resume_at, '2026-11-16T00:22:00.000Z');

	const finished = plan.rows.attempts.find((row) => row.id === 'attempt_finished');
	assert.equal(finished.status, 'finished');
	assert.equal(finished.ended_at, '2026-11-15T01:45:00.000Z');
	assert.equal(finished.extended_ms, 300000);

	const violation = plan.rows.logs.find((row) => row.id === 'log_violation');
	assert.equal(violation.reason, 'Memuat ulang halaman ujian');
	assert.equal(violation.timestamp, '16/11/2026, 07.19.00');

	const settings = plan.rows.settings[0];
	assert.equal(settings.id, 'portal');
	assert.equal(settings.created_at, settings.updated_at);
	assert.equal(settings.initialized, 1);
});

test('unknown fields block by default and become explicit warnings when allowed', () => {
	const snapshot = snapshotFromObject({
		collections: { accounts: [account({ nickname: 'x' })], exams: [], attempts: [], logs: [] }
	});
	const blocked = transformSnapshot(snapshot);
	assert.ok(hasCode(blocked, 'unknown-field'));
	assert.equal(blocked.errors.length > 0, true);

	const allowed = transformSnapshot(snapshot, { allowDroppedFields: true });
	assert.equal(allowed.errors.length, 0);
	assert.ok(hasCode(allowed, 'unknown-field'));
	assert.equal(allowed.rows.accounts.length, 1);
});

test('duplicate document ids fail closed instead of overwriting', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [account(), account({ username: 'guru_lain' })],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'duplicate-document-id'));
});

test('usernames that collide after normalization fail closed', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [
				account({ id: 'a1', username: 'guru_uji' }),
				account({ id: 'a2', username: '  GURU_UJI  ' })
			],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'duplicate-username'));
});

test('invalid account role, hash, and document id mismatch fail closed', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [
				account({ role: 'admin' }),
				account({ id: 'a2', username: 'guru2', passwordHash: '$2b$10$bcrypt' }),
				account({ id: 'a3', username: 'guru3', data: null })
			],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'role-invalid'));
	assert.ok(hasCode(plan, 'password-hash-format-unsupported'));
});

test('nonstandard Argon2id parameters are an external compatibility blocker', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [
				account({
					passwordHash: '$argon2id$v=19$m=65536,t=3,p=1$c2FsdA$aGFzaA'
				})
			],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'password-hash-parameters-unsupported'));
	const report = buildReport({ snapshot, plan, mode: 'dry-run' });
	assert.equal(report.passwordHashes.incompatibleCount, 1);
	assert.equal(JSON.stringify(report).includes('$argon2'), false);
});

test('an active attempt with endedAt fails closed', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [attempt({ endedAt: '2026-11-16T01:00:00.000Z' })]
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'attempt-active-with-ended-at'));
});

test('attempt status, unlock code, and deadline are validated', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [
			attempt({ id: 'a1', status: 'submitted' }),
			attempt({ id: 'a2', unlockCode: '12x' }),
			attempt({ id: 'a3', deadline: 0 })
		]
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'attempt-status-invalid'));
	assert.ok(hasCode(plan, 'unlock-code-invalid'));
	assert.ok(hasCode(plan, 'invalid-range'));
});

test('exam URL policy conflicts and invalid PINs fail closed', () => {
	const snapshot = minimalSnapshot({
		exams: [
			exam({ id: 'e1', url: 'https://example.test/form', usesGlobalUrl: true }),
			exam({ id: 'e2', pin: '12' })
		]
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'exam-url-policy-conflict'));
	assert.ok(hasCode(plan, 'exam-pin-invalid') || hasCode(plan, 'invalid-length'));
});

test('legacy usesEnvUrl is mapped explicitly', () => {
	const snapshot = minimalSnapshot({
		exams: [exam({ usesGlobalUrl: undefined, usesEnvUrl: true })]
	});
	const plan = transformSnapshot(snapshot);
	assert.equal(plan.errors.length, 0);
	assert.ok(hasCode(plan, 'legacy-field-mapped'));
	assert.equal(plan.rows.exams[0].uses_global_url, 1);
});

test('missing timestamps block until explicitly filled', () => {
	const snapshot = minimalSnapshot({ exams: [exam({ createdAt: undefined, updatedAt: undefined })] });
	const blocked = transformSnapshot(snapshot);
	assert.ok(hasCode(blocked, 'missing-timestamp'));

	const filled = transformSnapshot(snapshot, {
		fillMissingTimestamps: '2026-11-16T00:00:00.000Z'
	});
	assert.equal(filled.errors.length, 0);
	assert.ok(hasCode(filled, 'timestamp-filled'));
	assert.equal(filled.rows.exams[0].created_at, '2026-11-16T00:00:00.000Z');
});

test('a missing createdAt is not silently replaced by startedAt', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [attempt({ createdAt: undefined })]
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'missing-timestamp'));
	assert.equal(plan.rows.attempts.length, 0);
});

test('missing lastResumeAt falls back to startedAt with a warning', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [attempt({ lastResumeAt: undefined })]
	});
	const plan = transformSnapshot(snapshot);
	assert.equal(plan.errors.length, 0);
	assert.ok(hasCode(plan, 'attempt-last-resume-defaulted'));
	assert.equal(plan.rows.attempts[0].last_resume_at, '2026-11-16T00:00:00.000Z');
});

test('orphan log references warn by default and block in strict mode', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [],
		logs: [log({ attemptId: 'attempt_missing', studentName: 'Beda', nisn: '1', subject: 'X' })]
	});
	const plan = transformSnapshot(snapshot);
	assert.equal(plan.errors.length, 0);
	assert.ok(hasCode(plan, 'orphan-log-attempt'));

	const strict = transformSnapshot(snapshot, { strictRelationships: true });
	assert.ok(hasCode(strict, 'orphan-log-attempt'));
	assert.ok(strict.errors.some((issue) => issue.code === 'orphan-log-attempt'));
});

test('orphan attempt exam references are retained with a warning', () => {
	const snapshot = minimalSnapshot({ exams: [], attempts: [attempt()] });
	const plan = transformSnapshot(snapshot);
	assert.equal(plan.errors.length, 0);
	assert.ok(hasCode(plan, 'orphan-attempt-exam'));
});

test('log snapshot mismatches are reported but preserved', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [attempt()],
		logs: [log({ studentName: 'Nama Lain' })]
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'log-snapshot-mismatch'));
	assert.equal(plan.rows.logs.length, 1);
});

test('legacy logs without attemptId and kind are preserved as null', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [attempt()],
		logs: [log({ attemptId: undefined, kind: undefined })]
	});
	const plan = transformSnapshot(snapshot);
	assert.equal(plan.errors.length, 0);
	assert.equal(plan.rows.logs.length, 1);
	assert.equal(plan.rows.logs[0].attempt_id, null);
	assert.equal(plan.rows.logs[0].kind, null);
	assert.equal(plan.rows.logs[0].reason, 'Memuat ulang halaman ujian');
	assert.equal(plan.rows.logs[0].student_name, 'Siswa Sintetis');
	assert.equal(hasCode(plan, 'orphan-log-attempt'), false);
});

test('partial legacy log identity keeps the present field and leaves the other null', () => {
	const missingKind = transformSnapshot(
		minimalSnapshot({
			exams: [exam()],
			attempts: [attempt()],
			logs: [log({ kind: undefined })]
		})
	);
	assert.equal(missingKind.errors.length, 0);
	assert.equal(missingKind.rows.logs[0].attempt_id, 'attempt_test');
	assert.equal(missingKind.rows.logs[0].kind, null);

	const missingAttempt = transformSnapshot(
		minimalSnapshot({
			exams: [exam()],
			attempts: [attempt()],
			logs: [log({ attemptId: undefined })]
		})
	);
	assert.equal(missingAttempt.errors.length, 0);
	assert.equal(missingAttempt.rows.logs[0].attempt_id, null);
	assert.equal(missingAttempt.rows.logs[0].kind, 'violation');
});

test('empty log identifiers and unknown kinds still fail closed', () => {
	const plan = transformSnapshot(
		minimalSnapshot({
			exams: [exam()],
			attempts: [attempt()],
			logs: [
				log({ id: 'log_empty_attempt', attemptId: '' }),
				log({ id: 'log_empty_kind', kind: '' }),
				log({ id: 'log_bad_kind', kind: 'note' })
			]
		})
	);
	assert.ok(hasCode(plan, 'invalid-length'));
	assert.ok(hasCode(plan, 'log-kind-invalid'));
	assert.equal(plan.errors.length >= 2, true);
});

test('optional detail is blocked unless explicitly dropped', () => {
	const snapshot = minimalSnapshot({
		exams: [exam()],
		attempts: [attempt()],
		logs: [log({ detail: 'extra' })]
	});
	const blocked = transformSnapshot(snapshot);
	assert.ok(hasCode(blocked, 'field-not-migrated'));
	const allowed = transformSnapshot(snapshot, { allowDroppedFields: true });
	assert.equal(allowed.errors.length, 0);
	assert.ok(hasCode(allowed, 'field-not-migrated'));
});

test('settings must be the singleton portal document', () => {
	const snapshot = snapshotFromObject({
		collections: { accounts: [], exams: [], attempts: [], logs: [] },
		settings: {
			id: 'other',
			googleFormUrl: '',
			webhookUrl: '',
			initialized: true,
			updatedAt: '2026-11-16T00:00:00.000Z'
		}
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'settings-document-id-unsupported'));
});

test('missing settings is not fabricated and is only a warning', () => {
	const plan = transformSnapshot(minimalSnapshot());
	assert.ok(hasCode(plan, 'settings-document-missing'));
	assert.equal(plan.rows.settings.length, 0);
});

test('unknown collections and top-level keys block by default', () => {
	const unknownCollection = snapshotFromObject({
		collections: { accounts: [], exams: [], attempts: [], logs: [], archive: [{ id: 'x' }] }
	});
	const plan = transformSnapshot(unknownCollection);
	assert.ok(hasCode(plan, 'unknown-collection'));

	const unknownTopLevel = snapshotFromObject({ accounts: [], exams: [], attempts: [], logs: [], extras: {} });
	const topPlan = transformSnapshot(unknownTopLevel);
	assert.ok(hasCode(topPlan, 'unknown-top-level-key'));
});

test('credential material blocks the plan', () => {
	const snapshot = snapshotFromObject({
		collections: {
			accounts: [account({ serviceAccount: 'secret' })],
			exams: [],
			attempts: [],
			logs: []
		}
	});
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'credential-field-detected'));
});

test('NUL characters are rejected', () => {
	const snapshot = minimalSnapshot({ exams: [exam({ subject: 'Informatika\u0000X' })] });
	const plan = transformSnapshot(snapshot);
	assert.ok(hasCode(plan, 'invalid-character'));
});

test('the report is redacted and deterministic', async () => {
	const snapshot = await readFixtureSnapshot();
	const plan = transformSnapshot(snapshot);
	const first = buildReport({ snapshot, plan, mode: 'dry-run' });
	const second = buildReport({ snapshot, plan, mode: 'dry-run' });
	assert.deepEqual(first, second);
	const serialized = JSON.stringify(first);
	assert.equal(serialized.includes('$argon2'), false);
	assert.equal(serialized.includes('SYNTHETIC/viewform'), false);
	assert.equal(first.tool.networkAccess, false);
});
