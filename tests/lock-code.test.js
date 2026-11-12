import assert from 'node:assert/strict';
import test from 'node:test';
import {
	UNLOCK_CODE_LENGTH,
	generateUnlockCode,
	normaliseUnlockCode,
	rotateUnlockCode,
	verifyUnlockCode
} from '../src/lib/server/lock-code.js';

test('unlock codes are six numeric digits', () => {
	for (let index = 0; index < 50; index += 1) {
		const code = generateUnlockCode();
		assert.equal(code.length, UNLOCK_CODE_LENGTH);
		assert.match(code, /^\d{6}$/);
	}
});

test('normalisation tolerates spaces and dashes', () => {
	assert.equal(normaliseUnlockCode(' 12 34-56 '), '123456');
	assert.equal(normaliseUnlockCode('12ab34'), '1234');
	assert.equal(normaliseUnlockCode(null), '');
});

test('verification accepts the exact code only', () => {
	assert.equal(verifyUnlockCode('123456', '123456'), true);
	assert.equal(verifyUnlockCode('123 456', '123456'), true);
	assert.equal(verifyUnlockCode('123457', '123456'), false);
	assert.equal(verifyUnlockCode('', '123456'), false);
});

test('rotation always produces a different code', () => {
	for (let index = 0; index < 50; index += 1) {
		const previous = generateUnlockCode();
		const next = rotateUnlockCode(previous);
		assert.match(next, /^\d{6}$/);
		assert.notEqual(next, previous);
	}
});
