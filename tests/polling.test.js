import assert from 'node:assert/strict';
import test from 'node:test';
import {
	jitteredDelay,
	mergeAttemptDelta,
	nextPollDelay,
	POLLING_POLICY
} from '../src/lib/polling.js';

test('jitter stays within twenty percent of the base delay', () => {
	assert.equal(jitteredDelay(5000, 0), 4000);
	assert.equal(jitteredDelay(5000, 0.5), 5000);
	assert.equal(jitteredDelay(5000, 0.999999), 6000);
});

test('hidden tabs use the slower interval', () => {
	assert.equal(
		nextPollDelay({
			activeMs: POLLING_POLICY.examActiveMs,
			hiddenMs: POLLING_POLICY.examHiddenMs,
			hidden: true,
			random: 0.5
		}),
		15000
	);
});

test('failures back off exponentially and stop at the cap', () => {
	assert.equal(
		nextPollDelay({
			activeMs: 5000,
			hiddenMs: 15000,
			failures: 1,
			random: 0.5
		}),
		10000
	);
	assert.equal(
		nextPollDelay({
			activeMs: 5000,
			hiddenMs: 15000,
			failures: 10,
			random: 0.5
		}),
		30000
	);
	assert.ok(
		nextPollDelay({
			activeMs: 5000,
			hiddenMs: 15000,
			failures: 10,
			random: 1
		}) <= 30000
	);
});

test('delta merge updates, adds, removes, and sorts attempts', () => {
	const current = [
		{ id: 'a', createdAt: '2026-01-01T00:00:01.000Z', status: 'active' },
		{ id: 'b', createdAt: '2026-01-01T00:00:02.000Z', status: 'active' }
	];
	const changed = [
		{ id: 'a', createdAt: '2026-01-01T00:00:01.000Z', status: 'finished' },
		{ id: 'c', createdAt: '2026-01-01T00:00:03.000Z', status: 'active' }
	];

	const merged = mergeAttemptDelta(current, changed, (attempt) => attempt.status === 'active');

	assert.deepEqual(
		merged.map((attempt) => attempt.id),
		['c', 'b']
	);
	assert.equal(merged.find((attempt) => attempt.id === 'b')?.status, 'active');
});
