import { expect, test } from '@playwright/test';

import {
	createExamViaBrowser,
	isolateNetwork,
	loginAsTeacher,
	startStudentExam,
	uniqueLabel
} from './helpers.js';

/**
 * One app switch long enough to count as a strike and far enough apart that the
 * server does not deduplicate the repeated reason.
 * @param {import('@playwright/test').Page} page
 */
async function appSwitch(page) {
	await page.evaluate(() => {
		Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
		document.dispatchEvent(new Event('visibilitychange'));
	});
	await page.waitForTimeout(1700);
	await page.evaluate(() => {
		Object.defineProperty(document, 'hidden', { configurable: true, get: () => false });
		document.dispatchEvent(new Event('visibilitychange'));
	});
	await page.waitForTimeout(2600);
}

test('a student can be locked and unlocked twice with rotating codes', async ({
	browser,
	page
}) => {
	await loginAsTeacher(page);
	const subject = uniqueLabel('Fisika Kunci');
	const pin = '2468';
	const studentName = uniqueLabel('Siswa Kunci');
	const nisn = String(10_000_000 + Math.floor(Math.random() * 89_999_999));
	await createExamViaBrowser(page, { subject, pin, duration: 45 });

	const studentContext = await browser.newContext();
	await isolateNetwork(studentContext);
	const studentPage = await studentContext.newPage();
	const overlay = studentPage.locator('#lockdownOverlay');
	const codes = [];

	try {
		await startStudentExam(studentPage, { name: studentName, nisn, subject, pin });
		await expect(studentPage.locator('#examIframe')).toBeVisible();

		await page.goto('/teacher/monitoring');
		const row = page.locator('tr', { hasText: studentName });
		await expect(row).toBeVisible({ timeout: 30_000 });

		for (let round = 1; round <= 2; round += 1) {
			for (let index = 0; index < 3; index += 1) await appSwitch(studentPage);
			await expect(overlay).toBeVisible({ timeout: 15_000 });
			await expect(row.getByText('Terkunci')).toBeVisible({ timeout: 40_000 });

			// The panel must show the code that is valid now, not the one from the
			// previous lockdown: every unlock rotates it.
			const code = (await row.locator('span.font-mono.font-bold').first().textContent())?.trim();
			expect(code).toMatch(/^\d{6}$/);
			expect(codes).not.toContain(code);
			codes.push(code);

			await overlay.locator('input').fill(code);
			await overlay.locator('button[type=submit]').click();
			await expect(overlay).toBeHidden({ timeout: 20_000 });
			await studentPage.waitForTimeout(1500);
		}
	} finally {
		await studentContext.close();
	}
});
