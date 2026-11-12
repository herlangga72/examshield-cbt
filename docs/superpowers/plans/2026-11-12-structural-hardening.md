# Rencana Penataan Struktural ExamShield CBT

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Menurunkan biaya perubahan dan risiko regresi dengan memecah halaman besar, menghapus duplikasi batas API, dan memasang safety net otomatis tanpa mengubah perilaku ujian.

**Architecture:** Refactor bertahap, bukan tulis ulang. Tahap 1 mengamankan perilaku yang ada dengan E2E dan CI, lalu menyatukan kontrak client/server. Setelah itu halaman siswa, admin, dan domain ujian dipecah menjadi modul dengan tanggung jawab tunggal. Setiap tahap harus menghasilkan aplikasi yang tetap bisa dipakai dan lulus tes yang sama.

**Tech Stack:** SvelteKit 3, Svelte 5 runes, Tailwind CSS 4, Bun 1.4, Node 22 untuk kompatibilitas development, Firestore dan file driver, Playwright, `node:test`/`bun test`.

## Global Constraints

- UI tetap berbahasa Indonesia dan mobile-first.
- Tidak ada perubahan perilaku ujian, anti-cheat, sesi, atau format data pada tahap refactor.
- Tidak ada migrasi framework, database, atau auth dalam rencana ini.
- Respons sukses tetap memakai `{ ok: true, ... }`. Respons error tetap memakai `{ message, code? }` dengan status HTTP yang sama.
- Setiap task harus lulus `bun run check`, tes unit terkait, dan E2E terkait sebelum commit.
- Commit kecil per task, bukan satu commit raksasa.
- File baru maksimal sekitar 250 baris. File halaman maksimal 200 baris setelah tahap UI selesai.
- Jangan menambah dependency baru kecuali disebutkan eksplisit di task.

---

## 1. Temuan Audit

| Temuan | Bukti | Dampak |
|---|---|---|
| Halaman siswa adalah God Component | `src/routes/+page.svelte` 820 baris, memegang state, timer, heartbeat, localStorage, fullscreen, proctoring, dan seluruh UI | Sulit dites, rawan regresi, perubahan kecil menyentuh banyak hal |
| Halaman admin juga terlalu besar | `src/routes/admin/+page.svelte` 540 baris | Form akun, tabel, settings, modal, dan logout bercampur |
| Domain ujian terlalu padat | `src/lib/server/attempts.js` 614 baris | Start, resume, heartbeat, violation, extend, unlock, end, dan serializer dalam satu file |
| Duplikasi client API | 4 implementasi `api()`: halaman siswa, halaman admin, `AdminLogin.svelte`, `teacher-api.js` | Penanganan error dan status bisa berbeda |
| Duplikasi boundary server | 8 guard guru, 3 guard superadmin, 13 blok `request.json()` try/catch, 8 catch `AttemptError` | Mudah lupa validasi atau status code yang konsisten |
| Driver database duplikatif | `db/file.js` dan `db/firestore.js` punya sekitar 25 method paralel, tanpa contract test | File dan Firestore bisa berperilaku berbeda tanpa terdeteksi |
| E2E tidak ada di repo | Skrip Playwright sebelumnya berada di `/tmp/examshield-e2e` | Tidak bisa dijalankan di CI atau oleh kontributor lain |
| Toolchain ganda | `package-lock.json` dan `bun.lock` hidup bersama, dev Node, produksi Bun | Risiko lockfile drift dan kebingungan kontributor |
| Artefak legacy | `CBT SMK Harapan.html` tidak direferensikan kode | Kebingungan sumber kebenaran UI |
| Route handler tebal | Validasi, auth, domain, dan error mapping bercampur di `+server.js` | Sulit dites per lapisan |

---

## 2. Target Struktur

```text
src/lib/
  api/
    client.js              # fetch wrapper + ApiError untuk semua role
  client/
    csv.js                 # util CSV
  server/
    errors.js              # AppError, AttemptError, AccountError
    http.js                # requireTeacher, requireSuperadmin, readJson, errorResponse
    validation.js          # parser field request yang dipakai ulang
    attempts/
      index.js             # re-export API publik lama
      model.js             # status, remaining time, serializer
      start.js
      resume.js
      progress.js          # heartbeat + violation
      teacher.js           # extend, force-end, list
      end.js
  student/
    portal.svelte.js       # state machine + orchestration
    attempt-storage.js     # clientId + attempt localStorage
    heartbeat.js
    locks.js               # fullscreen, keyboard, wake lock
    steps/
      LoginStep.svelte
      SelectStep.svelte
      ExamStep.svelte
    PortalNotice.svelte
  admin/
    accounts.svelte.js
    settings.svelte.js
    AccountCreateForm.svelte
    AccountTable.svelte
    PortalSettingsForm.svelte
    ResetPasswordModal.svelte
  teacher/
    components/            # header, stat card, empty state, confirm dialog
e2e/
  playwright.config.js
  login.spec.js
  student-flow.spec.js
  teacher-dashboard.spec.js
  admin-accounts.spec.js
```

Prinsipnya: halaman menjadi komposisi, bukan tempat seluruh logika. Modul domain tidak tahu tentang Svelte. Komponen UI tidak tahu detail HTTP atau database.

---

## 3. Roadmap

| Tahap | Fokus | Outcome | Estimasi |
|---|---|---|---|
| 0 | Safety net | E2E masuk repo, CI hijau, contract test database | 1-2 hari |
| 1 | Batas modul | Client API dan server HTTP/error helpers dipakai semua route | 2-3 hari |
| 2 | Portal siswa | `+page.svelte` di bawah 200 baris, logika pindah ke modul teruji | 3-5 hari |
| 3 | Admin dan guru | Halaman admin/guru dipecah menjadi komponen dan state module | 3-4 hari |
| 4 | Domain server | `attempts.js` dipecah, kontrak driver database stabil | 3-5 hari |
| 5 | Toolchain dan hardening | Satu package manager, CI binary smoke test, dokumentasi arsitektur | 1-2 hari |

Urutan ini sengaja: jangan memecah halaman besar sebelum E2E ada di repo dan CI.

---

## 4. Rencana Eksekusi Tahap 0 dan 1

### Task 1: Pindahkan E2E ke repo

**Files:**
- Create: `e2e/playwright.config.js`
- Create: `e2e/login.spec.js`
- Create: `e2e/student-flow.spec.js`
- Create: `bunfig.toml`
- Modify: `.gitignore`
- Modify: `package.json`
- Modify: `bun.lock`, `package-lock.json`

**Interfaces:**
- Consumes: aplikasi di `http://127.0.0.1:4173`.
- Produces: perintah `bun run test:e2e` dan `bun run test:e2e:ui`.

- [ ] **Step 1: Tambahkan Playwright sebagai devDependency**

```bash
bun add -d @playwright/test
npm install --package-lock-only
bunx playwright install chromium
```

- [ ] **Step 2: Scope discovery Bun ke folder `tests/`**

Buat `bunfig.toml` agar `bun test` tidak memuat spec Playwright di `e2e/`.

```toml
[test]
root = "tests"
```

- [ ] **Step 3: Tulis konfigurasi Playwright**

```js
// e2e/playwright.config.js
import { defineConfig, devices } from '@playwright/test';

export default defineConfig({
	testDir: '.',
	fullyParallel: false,
	forbidOnly: Boolean(process.env.CI),
	retries: process.env.CI ? 2 : 0,
	workers: 1,
	reporter: process.env.CI ? 'github' : 'list',
	use: {
		baseURL: process.env.E2E_BASE_URL || 'http://127.0.0.1:4173',
		trace: 'retain-on-failure',
		screenshot: 'only-on-failure'
	},
	projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
	webServer: process.env.E2E_BASE_URL
		? undefined
		: {
				command: 'bun run dev -- --host 127.0.0.1 --port 4173',
				url: 'http://127.0.0.1:4173',
				reuseExistingServer: !process.env.CI,
				timeout: 120_000
			}
});
```

- [ ] **Step 4: Tulis tes login yang sudah ada sebagai spec**

```js
// e2e/login.spec.js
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
```

- [ ] **Step 5: Tulis tes alur siswa**

```js
// e2e/student-flow.spec.js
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
```

- [ ] **Step 6: Tambahkan script package**

```json
{
	"scripts": {
		"test:e2e": "playwright test --config e2e/playwright.config.js",
		"test:e2e:ui": "playwright test --ui --config e2e/playwright.config.js"
	}
}
```

- [ ] **Step 7: Jalankan dan pastikan lulus**

```bash
bun run test:e2e
```

Expected: semua spec lulus, termasuk 390px dan 360px.

- [ ] **Step 8: Commit**

```bash
git add e2e package.json bun.lock package-lock.json bunfig.toml .gitignore
git commit -m "test: bring role flows into the repository"
```

---

### Task 2: Tambahkan CI quality gate

**Files:**
- Create: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: `bun.lock`, `e2e/`.
- Produces: status check wajib untuk `quality`, `binary`, dan `e2e`.

- [ ] **Step 1: Tulis workflow**

```yaml
name: CI

on:
  push:
    branches: [master]
  pull_request:

jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: oven-sh/setup-bun@v2
        with:
          bun-version: 1.4.2
      - run: bun install --frozen-lockfile
      - run: bun run check
      - run: bun test
      - run: node --test tests/

  binary:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: oven-sh/setup-bun@v2
        with:
          bun-version: 1.4.2
      - run: bun install --frozen-lockfile
      - run: bun run build:binary
      - name: Smoke test the binary
        run: |
          ./examshield &
          pid=$!
          trap "kill $pid" EXIT
          for i in $(seq 1 20); do
            if curl --fail http://127.0.0.1:3000/; then exit 0; fi
            sleep 1
          done
          exit 1
        env:
          PORT: 3000
          DATA_DRIVER: file
          SESSION_SECRET: ci-secret-ci-secret-ci-secret
          DATA_DIR: /tmp/examshield-ci

  e2e:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: oven-sh/setup-bun@v2
        with:
          bun-version: 1.4.2
      - run: bun install --frozen-lockfile
      - run: bunx playwright install --with-deps chromium
      - run: bun run test:e2e
```

- [ ] **Step 2: Validasi YAML**

```bash
python3 -c "import yaml; yaml.safe_load(open('.github/workflows/ci.yml'))"
```

Expected: tidak ada error sintaks.

- [ ] **Step 3: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "ci: gate checks, tests, binary, and e2e"
```

---

### Task 3: Satukan client API

**Files:**
- Create: `src/lib/api/client.js`
- Create: `src/lib/client/csv.js`
- Create: `tests/api-client.test.js`
- Modify: `src/routes/+page.svelte`
- Modify: `src/routes/admin/+page.svelte`
- Modify: `src/routes/admin/AdminLogin.svelte`
- Modify: `src/lib/teacher-api.js`

**Interfaces:**
- Produces: `api(url, options?) => Promise<any>` dan `ApiError` dengan `status` dan `code`.
- Consumes: `fetch` global.

- [ ] **Step 1: Tulis tes yang gagal**

```js
// tests/api-client.test.js
import assert from 'node:assert/strict';
import test from 'node:test';
import { ApiError, api } from '../src/lib/api/client.js';

test('api mengembalikan payload sukses', async () => {
	const original = globalThis.fetch;
	globalThis.fetch = async () => new Response(JSON.stringify({ ok: true }), { status: 200 });
	try {
		assert.deepEqual(await api('/api/contoh'), { ok: true });
	} finally {
		globalThis.fetch = original;
	}
});

test('api melempar ApiError dengan status dan code', async () => {
	const original = globalThis.fetch;
	globalThis.fetch = async () =>
		new Response(JSON.stringify({ message: 'PIN salah', code: 'pin-invalid' }), { status: 403 });
	try {
		await assert.rejects(
			() => api('/api/contoh'),
			(error) =>
				error instanceof ApiError &&
				error.status === 403 &&
				error.code === 'pin-invalid' &&
				error.message === 'PIN salah'
		);
	} finally {
		globalThis.fetch = original;
	}
});
```

- [ ] **Step 2: Jalankan tes dan pastikan gagal**

```bash
bun test tests/api-client.test.js
```

Expected: FAIL karena modul belum ada.

- [ ] **Step 3: Implementasi**

```js
// src/lib/api/client.js
export class ApiError extends Error {
	/**
	 * @param {string} message
	 * @param {{ status?: number, code?: string }} [options]
	 */
	constructor(message, options = {}) {
		super(message);
		this.name = 'ApiError';
		this.status = options.status ?? 0;
		this.code = options.code ?? '';
	}
}

/**
 * @param {string} url
 * @param {RequestInit} [options]
 */
export async function api(url, options = {}) {
	const response = await fetch(url, options);
	const payload = await response.json().catch(() => ({}));
	if (!response.ok) {
		throw new ApiError(payload.message || 'Terjadi kesalahan pada server.', {
			status: response.status,
			code: payload.code
		});
	}
	return payload;
}
```

- [ ] **Step 4: Ganti empat implementasi lama**

`src/routes/+page.svelte`:

```js
import { ApiError, api } from '#lib/api/client.js';
```

Hapus `async function api(...)`. Ganti pemeriksaan `error.status`/`error.code` menjadi `error instanceof ApiError`.

`src/routes/admin/+page.svelte` dan `src/routes/admin/AdminLogin.svelte`:

```js
import { api } from '#lib/api/client.js';
```

Hapus fungsi `api` lokal.

`src/lib/teacher-api.js`:

```js
export { api } from './api/client.js';
export { downloadCsv } from './client/csv.js';
```

Pindahkan implementasi `downloadCsv` dari `src/lib/teacher-api.js` ke `src/lib/client/csv.js` tanpa mengubah isinya. Import `downloadCsv` di `src/routes/teacher/violations/+page.svelte` tetap dari `#lib/teacher-api.js` agar route tidak perlu diubah.

- [ ] **Step 5: Jalankan tes dan build**

```bash
bun test tests/api-client.test.js
bun run check
bun run build
```

Expected: semua lulus.

- [ ] **Step 6: Commit**

```bash
git add src/lib/api/client.js src/lib/client/csv.js tests/api-client.test.js src/routes/+page.svelte src/routes/admin/+page.svelte src/routes/admin/AdminLogin.svelte src/lib/teacher-api.js
git commit -m "refactor: share one client api contract"
```

---

### Task 4: Satukan error dan HTTP boundary server

**Files:**
- Create: `src/lib/server/errors.js`
- Create: `src/lib/server/http.js`
- Create: `tests/server-http.test.js`
- Modify: `src/lib/server/attempts.js`
- Modify: `src/lib/server/accounts.js`
- Modify: semua `src/routes/api/**/+server.js` yang memakai guard atau `request.json`

**Interfaces:**
- Produces: `AppError`, `requireTeacher(locals)`, `requireSuperadmin(locals)`, `readJson(request)`, `errorResponse(error)`.
- Consumes: `AttemptError` yang sekarang menjadi turunan `AppError`.

- [ ] **Step 1: Tulis tes helper**

```js
// tests/server-http.test.js
import assert from 'node:assert/strict';
import test from 'node:test';
import { AppError } from '../src/lib/server/errors.js';
import { errorResponse, readJson, requireTeacher } from '../src/lib/server/http.js';

test('requireTeacher mengembalikan response 401 tanpa sesi guru', async () => {
	const response = requireTeacher({ teacher: false });
	assert.equal(response.status, 401);
	assert.equal((await response.json()).message, 'Akses guru diperlukan.');
});

test('requireTeacher lolos untuk guru', () => {
	assert.equal(requireTeacher({ teacher: true }), null);
});

test('readJson menolak body rusak', async () => {
	const response = await readJson(new Request('http://local', { method: 'POST', body: '{' }));
	assert.equal(response.status, 400);
});

test('errorResponse memetakan AppError', async () => {
	const response = errorResponse(new AppError('PIN salah', { status: 403, code: 'pin-invalid' }));
	assert.equal(response.status, 403);
	assert.deepEqual(await response.json(), { message: 'PIN salah', code: 'pin-invalid' });
});
```

- [ ] **Step 2: Jalankan dan pastikan gagal**

```bash
bun test tests/server-http.test.js
```

Expected: FAIL karena modul belum ada.

- [ ] **Step 3: Implementasi error**

```js
// src/lib/server/errors.js
export class AppError extends Error {
	/**
	 * @param {string} message
	 * @param {{ status?: number, code?: string }} [options]
	 */
	constructor(message, options = {}) {
		super(message);
		this.name = 'AppError';
		this.status = options.status ?? 400;
		this.code = options.code ?? 'bad-request';
	}
}

export class AttemptError extends AppError {
	constructor(message, status = 400, code = 'attempt-error') {
		super(message, { status, code });
		this.name = 'AttemptError';
	}
}
```

Di `src/lib/server/attempts.js`, hapus deklarasi `AttemptError` lama dan impor dari `errors.js`. Re-export agar import lama tetap bekerja:

```js
export { AttemptError } from './errors.js';
```

Di `src/lib/server/accounts.js`, ganti semua `throw new Error(...)` dengan `AppError`:

```js
import { AppError } from './errors.js';
```

| Kasus | Status | Code |
|---|---|---|
| Username kosong, password tidak valid, role/status tidak valid | 400 | `account-invalid` |
| Username sudah dipakai | 409 | `username-taken` |
| Akun tidak ditemukan | 404 | `account-not-found` |
| Menurunkan/menonaktifkan/menghapus akun sendiri | 403 | `self-protected` |
| Harus tersisa minimal satu superadmin aktif | 409 | `last-superadmin` |

- [ ] **Step 4: Implementasi HTTP helper**

```js
// src/lib/server/http.js
import { json } from '@sveltejs/kit';
import { AppError } from './errors.js';

export function requireTeacher(locals) {
	if (!locals.teacher) return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	return null;
}

export function requireSuperadmin(locals) {
	if (!locals.superadmin) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}
	return null;
}

export async function readJson(request) {
	try {
		return await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}
}

export function errorResponse(error) {
	if (error instanceof AppError) {
		return json({ message: error.message, code: error.code }, { status: error.status });
	}
	console.error('[examshield] Unhandled API error:', error);
	return json({ message: 'Terjadi kesalahan pada server.' }, { status: 500 });
}
```

- [ ] **Step 5: Refactor route secara bertahap**

Ganti pola ini:

```js
if (!locals.teacher) {
	return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
}
```

Menjadi:

```js
const denied = requireTeacher(locals);
if (denied) return denied;
```

Ganti:

```js
let body;
try {
	body = await request.json();
} catch {
	return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
}
```

Menjadi:

```js
const body = await readJson(request);
if (body instanceof Response) return body;
```

Ganti catch `AttemptError` lokal:

```js
} catch (error) {
	if (error instanceof AttemptError) {
		return json({ message: error.message, code: error.code }, { status: error.status });
	}
	throw error;
}
```

Menjadi:

```js
} catch (error) {
	return errorResponse(error);
}
```

File yang wajib diubah:
- `src/routes/api/attempts/+server.js`
- `src/routes/api/attempts/[id]/exit/+server.js`
- `src/routes/api/attempts/[id]/extend/+server.js`
- `src/routes/api/attempts/[id]/force-end/+server.js`
- `src/routes/api/attempts/[id]/heartbeat/+server.js`
- `src/routes/api/attempts/[id]/resume/+server.js`
- `src/routes/api/attempts/[id]/unlock/+server.js`
- `src/routes/api/attempts/[id]/violations/+server.js`
- `src/routes/api/exams/+server.js`
- `src/routes/api/exams/[id]/+server.js`
- `src/routes/api/exams/[id]/shuffle-pin/+server.js`
- `src/routes/api/exams/[id]/unlock/+server.js`
- `src/routes/api/logs/+server.js`
- `src/routes/api/settings/+server.js`
- `src/routes/api/admin/accounts/+server.js`
- `src/routes/api/admin/accounts/[id]/+server.js`
- `src/routes/api/admin/settings/+server.js`

Untuk endpoint yang bukan guru/superadmin, tetap pakai `readJson` dan `errorResponse` saja.

- [ ] **Step 6: Verifikasi tidak ada pola lama yang tersisa**

```bash
rg -n "Format permintaan tidak valid" src/routes/api
rg -n "if \(!locals\.teacher\)" src/routes/api
rg -n "if \(!locals\.superadmin" src/routes/api
```

Expected: hanya muncul di `src/lib/server/http.js`.

- [ ] **Step 7: Jalankan semua tes dan E2E**

```bash
bun test
bun run check
bun run test:e2e
```

Expected: lulus.

- [ ] **Step 8: Commit**

```bash
git add src/lib/server/errors.js src/lib/server/http.js src/lib/server/attempts.js src/lib/server/accounts.js src/routes/api tests/server-http.test.js
git commit -m "refactor: centralize api guards and error mapping"
```

---

### Task 5: Tambahkan contract test file driver

**Files:**
- Create: `tests/db-contract.test.js`
- Modify: `src/lib/server/db/file.js` hanya jika ada bug yang ditemukan

**Interfaces:**
- Consumes: `createFileDatabase(dataDir)`.
- Produces: satu rangkaian skenario yang mengunci perilaku driver file. Contract test Firestore ditambahkan pada Tahap 4 saat emulator tersedia.

- [ ] **Step 1: Tulis contract test untuk file driver**

```js
// tests/db-contract.test.js
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { createFileDatabase } from '../src/lib/server/db/file.js';

test('file driver memenuhi kontrak akun, ujian, attempt, dan settings', async () => {
	const dir = await mkdtemp(join(tmpdir(), 'examshield-db-'));
	const db = createFileDatabase(dir);
	await db.init();

	const account = await db.createAccount({
		id: 'acc_1',
		username: 'guru_uji',
		passwordHash: 'hash',
		role: 'teacher',
		active: true,
		createdAt: new Date().toISOString(),
		updatedAt: new Date().toISOString()
	});
	assert.equal((await db.findAccountByUsername('guru_uji'))?.id, account.id);
	assert.equal(await db.countActiveSuperadmins(), 0);

	await db.createExam({ id: 'exam_1', subject: 'Informatika' });
	assert.equal((await db.listExams()).length, 1);

	await db.createAttempt({ id: 'attempt_1', examId: 'exam_1', nisn: '12345678' });
	assert.equal((await db.findAttempt('attempt_1'))?.id, 'attempt_1');
	assert.equal((await db.findAttemptsByNisn('12345678')).length, 1);

	await db.updateSettings({ googleFormUrl: 'https://example.com/form' });
	assert.equal((await db.getSettings()).googleFormUrl, 'https://example.com/form');

	await rm(dir, { recursive: true, force: true });
});
```

- [ ] **Step 2: Jalankan tes**

```bash
bun test tests/db-contract.test.js
```

Expected: PASS untuk file driver. Jika gagal, perbaiki driver file terlebih dahulu.

- [ ] **Step 3: Commit**

```bash
git add tests/db-contract.test.js
git commit -m "test: lock the database driver contract"
```

---

### Task 6: Dokumentasikan arsitektur dan bersihkan artefak legacy

**Files:**
- Create: `docs/architecture.md`
- Modify: `README.md`
- Delete atau pindahkan: `CBT SMK Harapan.html`
- Modify: `.dockerignore`, `.gcloudignore` jika file legacy dihapus

- [ ] **Step 1: Tulis peta arsitektur**

`docs/architecture.md` harus memuat:
- alur request: browser -> SvelteKit route -> `src/lib/server` -> `db`.
- batas modul: client API, server HTTP, domain, database.
- aturan: route handler tipis, domain tidak impor Svelte, komponen tidak fetch langsung.
- daftar driver database dan cara menjalankan contract test.

- [ ] **Step 2: Arsipkan prototipe legacy**

```bash
mkdir -p docs/archive
git mv "CBT SMK Harapan.html" docs/archive/cbt-smk-harapan-legacy.html
```

Hapus entri `CBT SMK Harapan.html` dari `.dockerignore` dan `.gcloudignore`, lalu tambahkan `docs/archive` jika tidak perlu masuk image.

- [ ] **Step 3: Perbarui README**

Tambahkan bagian "Arsitektur" yang menunjuk ke `docs/architecture.md` dan bagian "Tes" yang mencantumkan:

```bash
bun run check
bun test
bun run test:e2e
```

- [ ] **Step 4: Commit**

```bash
git add docs/architecture.md README.md .dockerignore .gcloudignore docs/archive
git commit -m "docs: map the module boundaries and archive the legacy prototype"
```

---

## 5. Rencana Lanjutan Setelah Tahap 1

### Tahap 2: Portal siswa

Pecah `src/routes/+page.svelte` menjadi:
- `src/lib/student/attempt-storage.js`: `getClientId`, `readStoredAttempt`, `storeAttempt`, `clearStoredAttempt`.
- `src/lib/student/heartbeat.js`: penjadwalan, single-flight, backoff, visibility.
- `src/lib/student/locks.js`: fullscreen, keyboard lock, wake lock.
- `src/lib/student/portal.svelte.js`: state phase, attempt, timer, notice, dan aksi.
- `src/lib/student/steps/*.svelte`: login, select, exam.
- `src/lib/components/PortalNotice.svelte` dan modal yang sudah ada.

Target: `+page.svelte` hanya merakit komponen dan mengelola lifecycle.

### Tahap 3: Admin dan guru

- Pecah `src/routes/admin/+page.svelte` menjadi `AccountCreateForm`, `AccountTable`, `PortalSettingsForm`, `ResetPasswordModal`, dan `admin/accounts.svelte.js`.
- Buat komponen guru bersama: `TeacherPageHeader`, `StatCard`, `EmptyState`, `ConfirmDialog`.
- Pecah `teacher/monitoring`, `teacher/exams`, dan `teacher/violations` menjadi komponen fitur.
- Semua mutasi admin/guru memakai client API yang sama.

### Tahap 4: Domain server

- Pecah `src/lib/server/attempts.js` menjadi `attempts/model.js`, `start.js`, `resume.js`, `progress.js`, `teacher.js`, `end.js`, dan `index.js`.
- Pertahankan re-export dari `attempts/index.js` agar route tidak berubah sekaligus.
- Tambahkan `validation.js` untuk parser field yang berulang.
- Perluas contract test database ke skenario update dan delete.

### Tahap 5: Toolchain dan hardening

- Pilih Bun sebagai package manager kanonis, hapus `package-lock.json`, dan perbarui README/CI.
- Jika Node tetap didukung, tambahkan pengecekan sinkronisasi lockfile. Rekomendasi: Bun-only karena produksi sudah Bun.
- Tambahkan smoke test binary dan container ke CI.
- Tambahkan `docs/architecture.md` sebagai sumber kebenaran struktur.

---

## 6. Risiko dan Mitigasi

| Risiko | Mitigasi |
|---|---|
| Refactor mengubah perilaku anti-cheat | E2E dan unit test `proctoring.js` harus lulus di setiap task |
| Halaman siswa makin sulit dipecah | Lakukan setelah E2E masuk repo, pecah per tanggung jawab, bukan per baris |
| API client berubah bentuk error | Pertahankan `message`, `status`, `code`; tes kontrak error |
| Driver database berbeda diam-diam | Contract test file sekarang, Firestore di Tahap 4 |
| Dua lockfile drift | Putuskan Bun-only pada Tahap 5, sebelum menambah dependency besar |
| Binary build patch rapuh | Pertahankan script yang gagal keras jika pola adapter berubah, dan jalankan binary smoke test di CI |

## 7. Definition of Done Tahap 1

- [ ] `e2e/` ada di repo dan `bun run test:e2e` lulus.
- [ ] CI menjalankan check, unit test, binary smoke test, dan E2E.
- [ ] Tidak ada implementasi `api()` duplikat di halaman.
- [ ] Semua route API memakai `readJson` dan `errorResponse`.
- [ ] Guard guru/superadmin hanya didefinisikan di `src/lib/server/http.js`.
- [ ] Contract test file driver lulus. Contract test Firestore masuk Tahap 4.
- [ ] `docs/architecture.md` ada dan README menunjuk ke sana.
- [ ] Prototipe legacy diarsipkan.
- [ ] `bun run check`, `bun test`, `bun run build:binary`, dan `bun run test:e2e` lulus.
