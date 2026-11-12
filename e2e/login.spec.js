import { expect, test } from '@playwright/test';

const roles = [
	{ path: '/', active: 'Siswa', heading: 'Masuk Ujian Siswa' },
	{ path: '/teacher/login', active: 'Guru', heading: 'Masuk Mode Guru' },
	{ path: '/admin', active: 'Admin', heading: 'Login Superadmin' }
];

for (const role of roles) {
	test(`login ${role.active} memakai satu layout`, async ({ page }) => {
		await page.goto(role.path);
		await expect(page.getByRole('heading', { name: role.heading })).toBeVisible();
		await expect(page.locator('nav[aria-label="Pilih jenis akses"]')).toBeVisible();
		await expect(page.locator('[aria-current="page"]')).toContainText(role.active);
	});
}

test('tidak ada overflow horizontal di 390px dan 360px', async ({ page }) => {
	for (const viewport of [
		{ width: 390, height: 844 },
		{ width: 360, height: 640 }
	]) {
		await page.setViewportSize(viewport);
		for (const path of ['/', '/teacher/login', '/admin']) {
			await page.goto(path);
			const overflow = await page.evaluate(
				() => document.documentElement.scrollWidth - window.innerWidth
			);
			expect(overflow, `${path} overflow di ${viewport.width}px`).toBeLessThanOrEqual(1);
		}
	}
});
