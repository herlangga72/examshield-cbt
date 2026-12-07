import { expect, test } from '@playwright/test';

import {
	createExamViaBrowser,
	e2e,
	isolateNetwork,
	loginAsTeacher,
	startStudentExam,
	uniqueLabel
} from './helpers.js';

test.beforeEach(async ({ context }) => {
	await isolateNetwork(context);
});

test('teacher settings page loads policy and saves an empty webhook', async ({ page }) => {
	await loginAsTeacher(page);

	await page.goto('/teacher/settings');
	await expect(page.getByRole('heading', { name: 'Pengaturan', exact: true })).toBeVisible();
	await expect(page.getByLabel('URL Webhook')).toHaveValue('');
	await expect(page.getByText('Strike sebelum terkunci')).toBeVisible();
	const strikes = page.getByLabel('Strike sebelum terkunci (1-10)');
	await expect(strikes).toHaveValue('3');
	await expect(strikes).toBeDisabled();
	await expect(page.getByLabel('Keluar singkat diabaikan (ms)')).toHaveValue('1200');
	await expect(page.getByLabel('Keluar lama langsung terkunci (ms)')).toHaveValue('6000');
	await expect(page.getByLabel('Duplikat pelanggaran diabaikan (ms)')).toHaveValue('3000');
	await expect(page.getByLabel('Batas muat ulang tanpa dihitung (ms)')).toHaveValue('1500');
	await expect(page.getByLabel('Panjang alasan pelanggaran (50-200 karakter)')).toHaveValue('200');
	await expect(page.getByRole('button', { name: 'Simpan Kebijakan' })).toHaveCount(0);

	// Empty webhook keeps delivery disabled while exercising the real
	// same-origin settings mutation and the reloaded page-load read.
	await page.getByRole('button', { name: 'Simpan Pengaturan' }).click();
	await expect(page.getByText('Pengaturan berhasil disimpan.')).toBeVisible();
	await expect(page.getByLabel('URL Webhook')).toHaveValue('');
});

test('violations and dashboard reflect a live student session', async ({ browser, page }) => {
	await loginAsTeacher(page);

	const subject = uniqueLabel('Biologi E2E');
	const pin = '1357';
	const studentName = uniqueLabel('Siswa Dashboard');
	const nisn = String(20_000_000 + Math.floor(Math.random() * 79_999_999));
	const reason = uniqueLabel('E2E pelanggaran');

	await createExamViaBrowser(page, { subject, pin, duration: 45 });

	const studentContext = await browser.newContext({ baseURL: e2e.baseURL });
	await isolateNetwork(studentContext);
	const studentPage = await studentContext.newPage();

	try {
		await startStudentExam(studentPage, { name: studentName, nisn, subject, pin });

		const attempt = await studentPage.evaluate(() => {
			const stored = JSON.parse(localStorage.getItem('examshield:attempt') || '{}');
			return {
				id: stored.id,
				clientId: localStorage.getItem('examshield:clientId')
			};
		});
		expect(attempt.id).toEqual(expect.any(String));
		expect(attempt.clientId).toEqual(expect.any(String));

		const violation = await studentPage.evaluate(
			async ({ attemptId, clientId, violationReason }) => {
				const response = await fetch(
					`/api/attempts/${encodeURIComponent(attemptId)}/violations`,
					{
						method: 'POST',
						headers: { 'Content-Type': 'application/json' },
						body: JSON.stringify({ clientId, reason: violationReason })
					}
				);
				return { status: response.status, body: await response.json().catch(() => ({})) };
			},
			{ attemptId: attempt.id, clientId: attempt.clientId, violationReason: reason }
		);
		expect(violation.status).toBe(200);
		expect(violation.body.ok).toBe(true);
	} finally {
		await studentContext.close();
	}

	await page.goto('/teacher');
	await expect(page.getByRole('heading', { name: 'Ringkasan Pengawasan' })).toBeVisible();

	const activeCard = page
		.locator('div.bg-white')
		.filter({ has: page.getByText('Sesi Aktif', { exact: true }) })
		.filter({ has: page.locator('p.text-2xl') })
		.first();
	await expect(activeCard).toBeVisible();
	const activeCount = Number((await activeCard.locator('p.text-2xl').innerText()).trim());
	expect(activeCount).toBeGreaterThan(0);

	const activeSection = page.locator('section').filter({ hasText: 'Sesi Aktif' });
	await expect(activeSection.getByText(studentName, { exact: true })).toBeVisible();
	await expect(activeSection.getByText(subject, { exact: false })).toBeVisible();

	const activitySection = page.locator('section').filter({ hasText: 'Aktivitas Terbaru' });
	await expect(activitySection.getByText(reason)).toBeVisible();

	await page.goto('/teacher/violations');
	await expect(page.getByRole('heading', { name: 'Catatan Pelanggaran' })).toBeVisible();
	const logsTable = page.locator('table');
	await expect(logsTable.getByText(studentName, { exact: true }).first()).toBeVisible();
	await expect(logsTable.getByText(nisn, { exact: true }).first()).toBeVisible();
	await expect(logsTable.getByText(subject, { exact: true }).first()).toBeVisible();
	await expect(logsTable.getByText(reason, { exact: true }).first()).toBeVisible();
});

test('admin bootstrap renders the login anonymously and data for a superadmin', async ({
	page
}) => {
	await page.goto('/admin');
	await expect(page.getByRole('heading', { name: 'Login Superadmin' })).toBeVisible();
	await expect(page.getByText('Daftar Akun Guru')).toHaveCount(0);

	await page.locator('#adminUser').fill(e2e.superadminUsername);
	await page.locator('#adminPass').fill(e2e.superadminPassword);
	await page.getByRole('button', { name: 'Masuk Dashboard' }).click();

	await expect(page.getByRole('heading', { name: 'ExamShield Superadmin' })).toBeVisible({
		timeout: 20_000
	});
	await expect(page.getByText('Daftar Akun Guru')).toBeVisible();
	await expect(page.getByText('2 akun', { exact: true })).toBeVisible();

	const accountsTable = page.locator('table');
	await expect(accountsTable.getByText(e2e.superadminUsername, { exact: true })).toBeVisible();
	await expect(accountsTable.getByText(e2e.teacherUsername, { exact: true })).toBeVisible();

	// The bootstrap read reports the Turso driver without credentials.
	await expect(page.getByText('Database', { exact: true })).toBeVisible();
	await expect(page.getByText(/^turso$/i)).toBeVisible();
});
