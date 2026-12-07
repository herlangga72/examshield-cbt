import { expect, test } from '@playwright/test';

import { e2e, isolateNetwork, loginAsTeacher, sessionFromPage } from './helpers.js';

test.beforeEach(async ({ context }) => {
	await isolateNetwork(context);
});

test('protected teacher routes redirect to the local login with next', async ({ page }) => {
	await page.goto('/teacher/monitoring');

	await page.waitForURL(
		(url) => url.pathname === '/teacher/login' && url.searchParams.get('next') === '/teacher/monitoring',
		{ timeout: 20_000 }
	);
	await expect(page.getByRole('heading', { name: 'Masuk Mode Guru' })).toBeVisible();
	await expect(page.getByLabel('Username')).toBeVisible();
});

test('invalid teacher credentials do not create a session', async ({ page }) => {
	await page.goto('/teacher/login');
	await page.locator('#teacherUser').fill(e2e.teacherUsername);
	await page.locator('#teacherPass').fill('definitely-not-the-password');
	await page.getByRole('button', { name: 'Masuk Panel Guru' }).click();

	await expect(page.getByRole('alert')).toContainText('Username atau Password Guru Salah!');
	await expect(page).toHaveURL(/\/teacher\/login/);

	const session = await sessionFromPage(page);
	expect(session.status).toBe(200);
	expect(session.body.user).toBeNull();
});

test('teacher login exposes the session, and logout revokes it', async ({ page }) => {
	await loginAsTeacher(page);

	const session = await sessionFromPage(page);
	expect(session.body.user).toMatchObject({
		username: e2e.teacherUsername,
		role: 'teacher'
	});

	await page.getByRole('button', { name: 'Keluar' }).click();
	await page.waitForURL((url) => url.pathname === '/', { timeout: 20_000 });

	const afterLogout = await sessionFromPage(page);
	expect(afterLogout.body.user).toBeNull();

	// A direct link after logout must land on the login screen again.
	await page.goto('/teacher/exams');
	await page.waitForURL(
		(url) => url.pathname === '/teacher/login' && url.searchParams.get('next') === '/teacher/exams',
		{ timeout: 20_000 }
	);
	await expect(page.getByRole('heading', { name: 'Masuk Mode Guru' })).toBeVisible();
});

test('teacher monitoring API rejects an anonymous caller', async ({ request }) => {
	const response = await request.get('/api/teacher/monitoring');
	expect(response.status()).toBe(401);
	const body = await response.json();
	expect(JSON.stringify(body)).not.toContain('e2e_teacher');
});
