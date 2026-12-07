import assert from 'node:assert/strict';
import test from 'node:test';
import { GET } from '../src/routes/api/session/+server.js';

/**
 * Invoke the session handler with a synthetic locals value.
 * @param {unknown} user
 */
async function callSession(user) {
	const response = GET({ locals: { user } });
	return {
		status: response.status,
		cacheControl: response.headers.get('cache-control'),
		body: await response.json()
	};
}

test('GET /api/session mengembalikan user null untuk tamu', async () => {
	const result = await callSession(null);

	assert.equal(result.status, 200);
	assert.equal(result.cacheControl, 'no-store');
	assert.deepEqual(result.body, { user: null });
});

test('GET /api/session hanya meneruskan id, username, dan role guru', async () => {
	const result = await callSession({
		id: 'acc_1',
		username: 'guru',
		role: 'teacher',
		passwordHash: '$argon2id$secret',
		sessionVersion: 4,
		active: true,
		internalNote: 'secret'
	});

	assert.equal(result.status, 200);
	assert.equal(result.cacheControl, 'no-store');
	assert.deepEqual(result.body, {
		user: { id: 'acc_1', username: 'guru', role: 'teacher' }
	});
	assert.doesNotMatch(JSON.stringify(result.body), /argon2|sessionVersion|internalNote/);
});

test('GET /api/session mempertahankan role superadmin tanpa menurunkan otorisasi', async () => {
	const result = await callSession({
		id: 'acc_admin',
		username: 'admin',
		role: 'superadmin'
	});

	assert.deepEqual(result.body, {
		user: { id: 'acc_admin', username: 'admin', role: 'superadmin' }
	});
});

test('GET /api/session menolak locals.user yang tidak lengkap sebagai null', async () => {
	for (const user of [
		undefined,
		'teacher',
		{},
		{ id: '', username: 'guru', role: 'teacher' },
		{ id: 'acc_1', username: '', role: 'teacher' },
		{ id: 'acc_1', username: 'guru', role: '' },
		{ id: 1, username: 'guru', role: 'teacher' }
	]) {
		const result = await callSession(user);
		assert.equal(result.status, 200);
		assert.deepEqual(result.body, { user: null });
	}
});
