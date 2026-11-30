import { expect } from '@playwright/test';
import { readE2eConfig } from './env.js';

export const e2e = readE2eConfig();

/**
 * Removes third-party and iframe network dependencies so the suite is fully
 * local. The app's only external asset is the Font Awesome stylesheet, and the
 * synthetic exam form is served from a loopback route.
 *
 * @param {import('@playwright/test').BrowserContext} context
 */
export async function isolateNetwork(context) {
	const localOrigin = new URL(e2e.baseURL).origin;
	// Registered first so the route-specific stubs below take precedence.
	// Anything else leaving loopback is aborted instead of reaching the
	// network, keeping the suite deterministic and offline.
	await context.route('**/*', (route) => {
		const requestUrl = new URL(route.request().url());
		if (requestUrl.protocol !== 'http:' && requestUrl.protocol !== 'https:') {
			return route.continue();
		}
		if (requestUrl.origin === localOrigin) return route.continue();
		return route.abort('blockedbyclient');
	});
	await context.route('https://cdnjs.cloudflare.com/**', (route) =>
		route.fulfill({ status: 200, contentType: 'text/css', body: '' })
	);
	await context.route('**/e2e-form*', (route) =>
		route.fulfill({
			status: 200,
			contentType: 'text/html',
			body: '<!doctype html><title>E2E Form</title><p>synthetic exam form</p>'
		})
	);
	await context.route('https://docs.google.com/**', (route) =>
		route.fulfill({ status: 200, contentType: 'text/html', body: '<!doctype html><title>blocked</title>' })
	);
}

/** @param {import('@playwright/test').Page} page */
export async function loginAsTeacher(page) {
	await page.goto('/teacher/login');
	await expect(page.getByRole('heading', { name: 'Masuk Mode Guru' })).toBeVisible();
	await page.locator('#teacherUser').fill(e2e.teacherUsername);
	await page.locator('#teacherPass').fill(e2e.teacherPassword);
	await Promise.all([
		page.waitForURL((url) => url.pathname === '/teacher', { timeout: 20_000 }),
		page.getByRole('button', { name: 'Masuk Panel Guru' }).click()
	]);
	await expect(page.getByRole('heading', { name: 'Ringkasan Pengawasan' })).toBeVisible();
}

/** @param {import('@playwright/test').Page} page */
export async function sessionFromPage(page) {
	return await page.evaluate(async () => {
		const response = await fetch('/api/session', { headers: { accept: 'application/json' } });
		return { status: response.status, body: await response.json().catch(() => null) };
	});
}

export function jakartaDate() {
	return new Intl.DateTimeFormat('en-CA', {
		timeZone: 'Asia/Jakarta',
		year: 'numeric',
		month: '2-digit',
		day: '2-digit'
	}).format(new Date());
}

let sequence = 0;

/** A per-run unique token for synthetic subjects and NISNs. */
export function uniqueLabel(prefix) {
	sequence += 1;
	return `${prefix} ${Date.now().toString(36)}-${sequence}-${Math.floor(Math.random() * 1000)}`;
}

/**
 * Creates an exam through the authenticated browser session. Using `fetch`
 * from the page keeps the same-origin cookie and `Origin` header, so this
 * exercises the real CSRF-protected endpoint.
 *
 * @param {import('@playwright/test').Page} page
 * @param {{ subject: string, pin: string, date?: string, startTime?: string, endTime?: string, duration?: number }} exam
 */
export async function createExamViaBrowser(page, exam) {
	const payload = await page.evaluate(async (input) => {
		const response = await fetch('/api/exams', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({
				subject: input.subject,
				date: input.date,
				startTime: input.startTime,
				endTime: input.endTime,
				duration: input.duration,
				pin: input.pin,
				url: ''
			})
		});
		const body = await response.json().catch(() => ({}));
		if (!response.ok) {
			throw new Error(`exam creation failed (${response.status}): ${JSON.stringify(body)}`);
		}
		return body;
	}, {
		subject: exam.subject,
		pin: exam.pin,
		date: exam.date ?? jakartaDate(),
		startTime: exam.startTime ?? '07:00',
		endTime: exam.endTime ?? '16:00',
		duration: exam.duration ?? 60
	});
	return payload;
}

/**
 * Walks the student UI: identity, exam card, optional wrong PIN, correct PIN.
 *
 * @param {import('@playwright/test').Page} page
 * @param {{ name: string, nisn: string, room?: string, subject: string, pin: string, wrongPin?: string }} student
 */
export async function startStudentExam(page, student) {
	await page.goto('/');
	await page.locator('#inputStudentName').fill(student.name);
	await page.locator('#inputStudentNisn').fill(student.nisn);
	await page.locator('#inputStudentRoom').fill(student.room ?? '1');
	await page.getByRole('button', { name: 'Lanjutkan ke Daftar Mapel' }).click();
	await expect(page.getByRole('heading', { name: 'Pilih Mata Pelajaran' })).toBeVisible();

	const card = page.locator('#examCardList > div').filter({ hasText: student.subject });
	await expect(card).toHaveCount(1);
	await card.getByRole('button', { name: 'Masuk Ujian' }).click();

	const pinInput = page.getByPlaceholder('PIN 4-6 Digit');
	await expect(pinInput).toBeVisible();

	if (student.wrongPin) {
		await pinInput.fill(student.wrongPin);
		await page.getByRole('button', { name: 'Mulai Ujian' }).click();
		await expect(page.getByText('PIN ujian salah! Silakan tanyakan kepada pengawas/guru.')).toBeVisible();
	}

	await pinInput.fill(student.pin);
	await page.getByRole('button', { name: 'Mulai Ujian' }).click();
	await expect(page.locator('#stepExamArea')).toBeVisible({ timeout: 20_000 });
}
