import { expect, test } from '@playwright/test';

test('siswa masuk lalu melihat daftar mapel', async ({ page }) => {
	await page.goto('/');
	await page.getByLabel('Nama Lengkap').fill('Siswa Uji');
	await page.getByLabel('NISN / Nomor Ujian').fill('12345678');
	await page.getByRole('button', { name: 'Lanjutkan ke Daftar Mapel' }).click();

	await expect(page.getByText('Pilih Mata Pelajaran')).toBeVisible();
	await expect(page.locator('header')).toHaveCount(1);
	await expect(page.locator('#stepStudentLogin')).toHaveCount(0);
});
