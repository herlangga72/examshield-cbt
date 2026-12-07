import assert from 'node:assert/strict';
import test from 'node:test';

import { parseTimestamp } from '../../../scripts/migrate-firestore/lib/time.mjs';

test('canonical UTC ISO strings are preserved', () => {
	const result = parseTimestamp('2026-11-16T00:00:00.000Z');
	assert.equal(result?.iso, '2026-11-16T00:00:00.000Z');
	assert.equal(result?.changed, false);
	assert.equal(result?.precisionLoss, false);
});

test('offset timestamps are converted to the same UTC instant', () => {
	const result = parseTimestamp('2026-11-16T10:00:00+07:00');
	assert.equal(result?.iso, '2026-11-16T03:00:00.000Z');
	assert.equal(result?.changed, true);
});

test('Firestore Timestamp objects are converted with precision-loss reporting', () => {
	const result = parseTimestamp({ _seconds: 1794787200, _nanoseconds: 123456000 });
	assert.equal(result?.iso, '2026-11-16T00:00:00.123Z');
	assert.equal(result?.precisionLoss, true);
	const exact = parseTimestamp({ seconds: 1794787200, nanoseconds: 0 });
	assert.equal(exact?.iso, '2026-11-16T00:00:00.000Z');
	assert.equal(exact?.precisionLoss, false);
});

test('Unix milliseconds are accepted', () => {
	assert.equal(parseTimestamp(1794787200000)?.iso, '2026-11-16T00:00:00.000Z');
});

test('naked local timestamps are rejected instead of guessed', () => {
	assert.equal(parseTimestamp('2026-11-16 07:00:00'), null);
	assert.equal(parseTimestamp('16/11/2026, 07.00.00'), null);
});

test('impossible calendar dates are rejected', () => {
	assert.equal(parseTimestamp('2026-02-31T00:00:00.000Z'), null);
	assert.equal(parseTimestamp('2026-13-01T00:00:00.000Z'), null);
});

test('invalid numeric timestamps are rejected', () => {
	assert.equal(parseTimestamp(-1), null);
	assert.equal(parseTimestamp(1.5), null);
	assert.equal(parseTimestamp({ _seconds: 1, _nanoseconds: 1_000_000_000 }), null);
});
