import { randomInt, timingSafeEqual } from 'node:crypto';

export const UNLOCK_CODE_LENGTH = 6;

/** @returns {string} */
export function generateUnlockCode() {
	return String(randomInt(0, 10 ** UNLOCK_CODE_LENGTH)).padStart(UNLOCK_CODE_LENGTH, '0');
}

/**
 * Keep only digits so a code copied with spaces or dashes still works.
 * @param {unknown} value
 * @returns {string}
 */
export function normaliseUnlockCode(value) {
	return String(value ?? '').replace(/\D/g, '').slice(0, UNLOCK_CODE_LENGTH);
}

/**
 * Generate a code that is guaranteed to differ from the previous one, so a
 * student cannot keep using the code after the lock was opened.
 * @param {unknown} previous
 * @returns {string}
 */
export function rotateUnlockCode(previous) {
	const current = normaliseUnlockCode(previous);
	let next = generateUnlockCode();
	while (next === current) next = generateUnlockCode();
	return next;
}

/**
 * @param {unknown} input
 * @param {unknown} expected
 * @returns {boolean}
 */
export function verifyUnlockCode(input, expected) {
	const actual = Buffer.from(normaliseUnlockCode(input));
	const wanted = Buffer.from(normaliseUnlockCode(expected));
	if (actual.length !== wanted.length || actual.length === 0) return false;
	return timingSafeEqual(actual, wanted);
}
