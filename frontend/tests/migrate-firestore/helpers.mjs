import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

import { parseSnapshotFiles } from '../../../scripts/migrate-firestore/lib/snapshot.mjs';

export const FIXTURE_PATH = fileURLToPath(
	new URL('./fixtures/synthetic-snapshot.json', import.meta.url)
);

export const VALID_HASH =
	'$argon2id$v=19$m=19456,t=2,p=1$c3ludGhldGljc2FsdA$aGFzaGhhc2hoYXNoaGFzaGhhc2g';

/** @returns {Promise<Record<string, any>>} */
export async function readFixtureObject() {
	return JSON.parse(await readFile(FIXTURE_PATH, 'utf8'));
}

/** @returns {Promise<import('../../../scripts/migrate-firestore/lib/snapshot.mjs').Snapshot>} */
export async function readFixtureSnapshot() {
	return snapshotFromObject(await readFixtureObject());
}

/** @param {Record<string, unknown>} object */
export function snapshotFromObject(object) {
	return parseSnapshotFiles(
		[{ name: 'snapshot.json', text: JSON.stringify(object) }],
		'synthetic://snapshot'
	);
}

/** @param {string} text */
export function snapshotFromJson(text) {
	return parseSnapshotFiles([{ name: 'snapshot.json', text }], 'synthetic://snapshot');
}

/** @param {Partial<Record<'accounts' | 'exams' | 'attempts' | 'logs', any[]>>} collections */
export function minimalSnapshot(collections = {}) {
	return snapshotFromObject({
		formatVersion: 1,
		collections: {
			accounts: [],
			exams: [],
			attempts: [],
			logs: [],
			...collections
		}
	});
}

/** @param {Record<string, unknown>} overrides */
export function account(overrides = {}) {
	return {
		id: 'acc_test',
		username: 'guru_uji',
		passwordHash: VALID_HASH,
		role: 'teacher',
		active: true,
		sessionVersion: 0,
		createdAt: '2026-11-10T00:00:00.000Z',
		updatedAt: '2026-11-10T00:00:00.000Z',
		...overrides
	};
}

/** @param {Record<string, unknown>} overrides */
export function exam(overrides = {}) {
	return {
		id: 'exam_test',
		subject: 'Informatika',
		date: '2026-11-16',
		startTime: '07:00',
		endTime: '09:00',
		duration: 60,
		pin: '1234',
		url: '',
		usesGlobalUrl: true,
		createdAt: '2026-11-10T00:00:00.000Z',
		updatedAt: '2026-11-10T00:00:00.000Z',
		...overrides
	};
}

/** @param {Record<string, unknown>} overrides */
export function attempt(overrides = {}) {
	return {
		id: 'attempt_test',
		examId: 'exam_test',
		subject: 'Informatika',
		studentName: 'Siswa Sintetis',
		nisn: '0000000099',
		clientId: 'client-synthetic-test',
		status: 'active',
		startedAt: '2026-11-16T00:00:00.000Z',
		deadline: 1763258400000,
		violations: 0,
		strikes: 0,
		unlockCount: 0,
		unlockCode: '123456',
		unlockCodeUpdatedAt: null,
		lastUnlockAt: null,
		resumeCount: 0,
		lastResumeAt: '2026-11-16T00:00:00.000Z',
		lastViolationAt: null,
		lastViolationReason: null,
		endedAt: null,
		exitReason: null,
		extensionCount: 0,
		extendedMs: 0,
		lastExtendedAt: null,
		lastExtensionReason: null,
		resumeAfterExtension: false,
		createdAt: '2026-11-16T00:00:00.000Z',
		updatedAt: '2026-11-16T00:00:00.000Z',
		...overrides
	};
}

/** @param {Record<string, unknown>} overrides */
export function log(overrides = {}) {
	return {
		id: 'log_test',
		attemptId: 'attempt_test',
		kind: 'violation',
		violationType: 'Memuat ulang halaman ujian',
		totalViolations: 1,
		studentName: 'Siswa Sintetis',
		nisn: '0000000099',
		subject: 'Informatika',
		timestamp: '16/11/2026, 07.00.00',
		createdAt: '2026-11-16T00:00:00.000Z',
		...overrides
	};
}
