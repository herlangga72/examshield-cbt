import assert from 'node:assert/strict';
import test from 'node:test';
import { hashPassword, verifyPassword } from '../src/lib/server/password.js';

test('hashPassword produces an Argon2id hash that verifies', async () => {
	const hash = await hashPassword('rahasia-uji-123');

	assert.match(hash, /^\$argon2id\$/);
	assert.equal(await verifyPassword(hash, 'rahasia-uji-123'), true);
	assert.equal(await verifyPassword(hash, 'password-salah'), false);
});

test('verifyPassword rejects a malformed hash without throwing', async () => {
	assert.equal(await verifyPassword('bukan-hash-argon2', 'apa-saja'), false);
});
