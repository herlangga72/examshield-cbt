import { expect, test } from '@playwright/test';

import {
	createExamViaBrowser,
	e2e,
	isolateNetwork,
	jakartaDate,
	loginAsTeacher,
	startStudentExam,
	uniqueLabel
} from './helpers.js';

test.beforeEach(async ({ context }) => {
	await isolateNetwork(context);
});

test('teacher creates an exam in the UI and the public projection omits secrets', async ({
	page,
	request
}) => {
	await loginAsTeacher(page);

	const subject = uniqueLabel('Matematika E2E');
	const pin = '4321';

	await page.goto('/teacher/exams');
	await expect(page.getByRole('heading', { name: 'Jadwal Ujian', exact: true })).toBeVisible();
	await page.locator('#formSubject').fill(subject);
	await page.locator('#formDate').fill(jakartaDate());
	await page.locator('#formPin').fill(pin);
	await page.locator('#formDuration').fill('45');
	await page.getByRole('button', { name: 'Simpan Jadwal Ujian' }).click();

	await expect(page.getByText('Jadwal ujian berhasil disimpan.')).toBeVisible();
	const table = page.locator('table');
	await expect(table.getByText(subject, { exact: true }).first()).toBeVisible();
	await expect(table.getByText(pin, { exact: true }).first()).toBeVisible();
	await expect(table.getByText('45 mnt', { exact: true }).first()).toBeVisible();

	// `request` has no session cookie, so this is the public projection.
	const publicResponse = await request.get('/api/exams');
	expect(publicResponse.ok()).toBeTruthy();
	const payload = await publicResponse.json();
	const publicExam = payload.exams.find((exam) => exam.subject === subject);
	expect(publicExam).toBeTruthy();
	expect(publicExam.id).toEqual(expect.any(String));
	expect(publicExam.hasForm).toBe(true);
	expect(publicExam).not.toHaveProperty('pin');
	expect(publicExam).not.toHaveProperty('url');
	expect(JSON.stringify(publicExam)).not.toContain(pin);
});

test('student unlock, heartbeat and teacher monitoring work end to end', async ({
	browser,
	page
}) => {
	await loginAsTeacher(page);

	const subject = uniqueLabel('Fisika E2E');
	const pin = '2468';
	const studentName = uniqueLabel('Siswa E2E');
	const nisn = String(10_000_000 + Math.floor(Math.random() * 89_999_999));

	await createExamViaBrowser(page, { subject, pin, duration: 45 });

	const studentContext = await browser.newContext({ baseURL: e2e.baseURL });
	await isolateNetwork(studentContext);
	const studentPage = await studentContext.newPage();

	try {
		const heartbeatResponse = studentPage.waitForResponse(
			(response) => {
				const url = new URL(response.url());
				return (
					response.request().method() === 'POST' &&
					/^\/api\/attempts\/[^/]+\/heartbeat$/.test(url.pathname)
				);
			},
			{ timeout: 45_000 }
		);

		await startStudentExam(studentPage, {
			name: studentName,
			nisn,
			subject,
			pin,
			wrongPin: '9999'
		});

		await expect(studentPage.locator('#stepExamArea')).toContainText(subject);
		await expect(studentPage.locator('#examIframe')).toHaveAttribute('title', 'Lembar soal ujian');

		const heartbeat = await heartbeatResponse;
		// A beat that echoes the state the page already renders comes back as an
		// empty 204. A drifted timer or a server-side change still returns 200.
		expect([200, 204]).toContain(heartbeat.status());
		if (heartbeat.status() === 204) {
			expect(await heartbeat.text()).toBe('');
		} else {
			expect(heartbeat.headers()['server-timing']).toContain('heartbeat');
			const heartbeatBody = await heartbeat.json();
			expect(heartbeatBody.ok).toBe(true);
			expect(typeof heartbeatBody.serverNow).toBe('number');
			expect(heartbeatBody.attempt.status).toBe('active');
			expect(heartbeatBody.attempt.remainingSeconds).toBeGreaterThan(0);
		}
	} finally {
		await studentContext.close();
	}

	await page.goto('/teacher/monitoring');
	await expect(page.getByRole('heading', { name: 'Pengawasan Langsung' })).toBeVisible();
	const monitoringTable = page.locator('table');
	await expect(monitoringTable.getByText(studentName, { exact: true }).first()).toBeVisible();
	await expect(monitoringTable.getByText(nisn, { exact: true }).first()).toBeVisible();
	await expect(monitoringTable.getByText(subject, { exact: true }).first()).toBeVisible();
	await expect(monitoringTable.getByText('Aktif', { exact: true }).first()).toBeVisible();
});
