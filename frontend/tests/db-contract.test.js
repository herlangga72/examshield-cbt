import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import test from 'node:test';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createFileDatabase } from '../src/lib/server/db/file.js';

test('file driver fulfills the account, exam, attempt, settings, and persistence contracts', async () => {
	const dir = await mkdtemp(join(tmpdir(), 'examshield-db-'));

	try {
		const db = createFileDatabase(dir);
		await db.init();

		const createdAt = new Date().toISOString();
		const account = await db.createAccount({
			id: 'acc_contract',
			username: 'guru_uji',
			passwordHash: 'hash',
			role: 'teacher',
			active: true,
			sessionVersion: 0,
			createdAt,
			updatedAt: createdAt
		});
		assert.equal((await db.findAccountByUsername('guru_uji'))?.id, account.id);
		assert.equal((await db.findAccountById(account.id))?.username, 'guru_uji');
		const updatedAccount = await db.updateAccount(account.id, {
			username: 'guru_updated',
			sessionVersion: 1
		});
		assert.equal(updatedAccount?.username, 'guru_updated');
		assert.equal(updatedAccount?.sessionVersion, 1);
		assert.equal((await db.findAccountByUsername('guru_updated'))?.id, account.id);
		assert.ok((await db.countActiveSuperadmins()) >= 1);

		const examCountBefore = (await db.listExams()).length;
		const exam = await db.createExam({
			id: 'exam_contract',
			subject: 'Informatika',
			date: '2026-11-12',
			startTime: '07:00',
			endTime: '08:00',
			duration: 60,
			pin: '1234',
			url: '',
			usesGlobalUrl: true
		});
		assert.equal((await db.listExams()).length, examCountBefore + 1);
		assert.equal((await db.findExam(exam.id))?.subject, 'Informatika');
		assert.equal((await db.updateExam(exam.id, { subject: 'Matematika' }))?.subject, 'Matematika');

		const attempt = await db.createAttempt({
			id: 'attempt_contract',
			examId: exam.id,
			nisn: '12345678',
			status: 'active',
			deadline: '2026-11-12T05:00:00.000Z',
			createdAt,
			updatedAt: createdAt,
			clientId: 'client_contract',
			violations: 0,
			strikes: 0,
			unlockCount: 0,
			unlockCode: '123456',
			extensionCount: 0
		});
		assert.equal((await db.findAttempt(attempt.id))?.id, attempt.id);
		assert.equal((await db.findAttempt(attempt.id))?.unlockCode, '123456');
		const attemptStatus = await db.findAttemptStatus(attempt.id);
		assert.equal(attemptStatus?.status, 'active');
		assert.equal(attemptStatus?.deadline, attempt.deadline);
		assert.equal(attemptStatus?.updatedAt, createdAt);
		assert.equal((await db.findAttemptsByNisn(attempt.nisn)).some((item) => item.id === attempt.id), true);
		assert.deepEqual(
			(await db.listActiveAttempts(10)).map((item) => item.id),
			[attempt.id]
		);
		assert.equal((await db.listActiveAttempts(1)).length, 1);
		assert.equal((await db.listAttempts(1)).length, 1);
		await db.mutateAttempt(attempt.id, () => ({ status: 'submitted', updatedAt: new Date().toISOString() }));
		const updatedAttempts = await db.listAttemptsUpdatedSince(createdAt);
		assert.equal(updatedAttempts.some((item) => item.id === attempt.id && item.status === 'submitted'), true);
		assert.equal((await db.listAttemptsUpdatedSince(createdAt, 1)).length, 1);

		await db.createLog({
			timestamp: '2026-11-12 07:00:00',
			studentName: 'Siswa A',
			nisn: '111',
			subject: 'Informatika',
			violationType: 'Uji',
			totalViolations: 1,
			kind: 'violation'
		});
		await db.createLog({
			timestamp: '2026-11-12 07:01:00',
			studentName: 'Siswa B',
			nisn: '222',
			subject: 'Informatika',
			violationType: 'Uji',
			totalViolations: 2,
			kind: 'violation'
		});
		assert.equal((await db.listRecentLogs(1)).length, 1);
		assert.equal((await db.listLogsSince(new Date(0).toISOString(), 1)).length, 1);
		assert.equal((await db.listLogsSince(new Date(Date.now() + 60_000).toISOString(), 10)).length, 0);

		await db.updateSettings({
			googleFormUrl: 'https://example.com/form',
			webhookUrl: 'https://example.com/webhook'
		});
		assert.deepEqual((await db.getSettings()).googleFormUrl, 'https://example.com/form');
		assert.deepEqual((await db.getSettings()).webhookUrl, 'https://example.com/webhook');

		const persistedDb = createFileDatabase(dir);
		await persistedDb.init();
		assert.equal((await persistedDb.findAccountById(account.id))?.username, 'guru_updated');
		assert.equal((await persistedDb.findExam(exam.id))?.subject, 'Matematika');
		assert.equal((await persistedDb.findAttempt(attempt.id))?.status, 'submitted');
		assert.equal((await persistedDb.findAttempt(attempt.id))?.unlockCode, '123456');
		assert.equal((await persistedDb.getSettings()).webhookUrl, 'https://example.com/webhook');

		assert.equal(await db.deleteAccount(account.id), true);
		assert.equal(await db.findAccountById(account.id), null);
		assert.equal(await db.deleteExam(exam.id), true);
		assert.equal(await db.findExam(exam.id), null);
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});
