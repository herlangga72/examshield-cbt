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
