import assert from 'node:assert/strict';
import test from 'node:test';
import {
	jitteredDelay,
	mergeAttemptDelta,
	nextPollDelay,
	POLLING_POLICY
} from '../src/lib/features/monitoring/polling.js';

test('polling policy matches the accepted foreground and hidden intervals', () => {
	assert.equal(POLLING_POLICY.examActiveMs, 8000);
	assert.ok(POLLING_POLICY.examHiddenMs >= 30000);
	assert.equal(POLLING_POLICY.teacherActiveMs, 30000);
	assert.ok(POLLING_POLICY.teacherHiddenMs >= 30000);
	// The unlock code rotates on every unlock, so a locked student has to be
	// followed closely enough that the panel never shows a spent code.
	assert.ok(POLLING_POLICY.teacherLockedMs <= 5000);
	assert.ok(POLLING_POLICY.teacherLockedMs < POLLING_POLICY.teacherActiveMs);
	assert.equal(POLLING_POLICY.dashboardActiveMs, 30000);
	assert.equal(POLLING_POLICY.dashboardHiddenMs, 60000);
	assert.ok(POLLING_POLICY.maxBackoffMs >= POLLING_POLICY.dashboardHiddenMs);
	assert.equal(POLLING_POLICY.jitterRatio, 0.2);
});

test('student foreground jitter is 8s plus or minus twenty percent', () => {
	assert.equal(jitteredDelay(8000, 0), 6400);
	assert.equal(jitteredDelay(8000, 0.5), 8000);
	assert.ok(jitteredDelay(8000, 0.999999) < 9600);
	assert.ok(jitteredDelay(8000, 0.999999) > 8000);
});

test('teacher foreground jitter is 30s plus or minus twenty percent', () => {
	assert.equal(jitteredDelay(30000, 0), 24000);
	assert.equal(jitteredDelay(30000, 0.5), 30000);
	assert.ok(jitteredDelay(30000, 0.999999) < 36000);
	assert.ok(jitteredDelay(30000, 0.999999) > 30000);
});

test('jitter stays within twenty percent of an arbitrary base delay', () => {
	assert.equal(jitteredDelay(5000, 0), 4000);
	assert.equal(jitteredDelay(5000, 0.5), 5000);
	assert.ok(jitteredDelay(5000, 0.999999) < 6000);
});

test('student foreground polls every 8s plus or minus twenty percent', () => {
	assert.equal(
		nextPollDelay({
			activeMs: POLLING_POLICY.examActiveMs,
			hiddenMs: POLLING_POLICY.examHiddenMs,
			random: 0
		}),
		6400
	);
	assert.equal(
		nextPollDelay({
			activeMs: POLLING_POLICY.examActiveMs,
			hiddenMs: POLLING_POLICY.examHiddenMs,
			random: 0.5
		}),
		8000
	);
	assert.ok(
		nextPollDelay({
			activeMs: POLLING_POLICY.examActiveMs,
			hiddenMs: POLLING_POLICY.examHiddenMs,
			random: 0.999999
		}) < 9600
	);
});

test('teacher foreground polls every 30s plus or minus twenty percent', () => {
	assert.equal(
		nextPollDelay({
			activeMs: POLLING_POLICY.teacherActiveMs,
			hiddenMs: POLLING_POLICY.teacherHiddenMs,
			random: 0.5
		}),
		30000
	);
	assert.equal(
		nextPollDelay({
			activeMs: POLLING_POLICY.dashboardActiveMs,
			hiddenMs: POLLING_POLICY.dashboardHiddenMs,
			random: 0.5
		}),
		30000
	);
	assert.ok(
		nextPollDelay({
			activeMs: POLLING_POLICY.teacherActiveMs,
			hiddenMs: POLLING_POLICY.teacherHiddenMs,
			random: 0.999999
		}) < 36000
	);
});

test('hidden dashboard polls every 60s and is not clamped to the retry cap', () => {
	const delay = (random) =>
		nextPollDelay({
			activeMs: POLLING_POLICY.dashboardActiveMs,
			hiddenMs: POLLING_POLICY.dashboardHiddenMs,
			hidden: true,
			random
		});

	assert.equal(delay(0), 48000);
	assert.equal(delay(0.5), 60000);
	assert.ok(delay(0.999999) < 72000);
	assert.ok(delay(0.999999) > 60000);
	// The old implementation always returned the 30 s backoff cap here.
	assert.notEqual(delay(0.999999), 30000);
	assert.ok(delay(0.5) > 30000);
});

test('failures back off exponentially and stay bounded', () => {
	assert.equal(
		nextPollDelay({
			activeMs: POLLING_POLICY.examActiveMs,
			hiddenMs: POLLING_POLICY.examHiddenMs,
			failures: 1,
			random: 0.5
		}),
		16000
	);
	assert.equal(
		nextPollDelay({
			activeMs: POLLING_POLICY.examActiveMs,
			hiddenMs: POLLING_POLICY.examHiddenMs,
			failures: 100,
			random: 0.5
		}),
		POLLING_POLICY.maxBackoffMs
	);
	assert.ok(
		nextPollDelay({
			activeMs: POLLING_POLICY.examActiveMs,
			hiddenMs: POLLING_POLICY.examHiddenMs,
			failures: 100,
			random: 1
		}) <= POLLING_POLICY.maxBackoffMs
	);
});

test('retries do not accelerate hidden polling below its normal interval', () => {
	assert.ok(
		nextPollDelay({
			activeMs: POLLING_POLICY.dashboardActiveMs,
			hiddenMs: POLLING_POLICY.dashboardHiddenMs,
			hidden: true,
			failures: 1,
			random: 0.5
		}) >= POLLING_POLICY.dashboardHiddenMs
	);
	assert.ok(
		nextPollDelay({
			activeMs: POLLING_POLICY.dashboardActiveMs,
			hiddenMs: POLLING_POLICY.dashboardHiddenMs,
			hidden: true,
			failures: 100,
			random: 1
		}) <= POLLING_POLICY.maxBackoffMs
	);
	assert.ok(
		nextPollDelay({
			activeMs: POLLING_POLICY.teacherActiveMs,
			hiddenMs: POLLING_POLICY.teacherHiddenMs,
			hidden: true,
			failures: 2,
			random: 0.5
		}) >= POLLING_POLICY.teacherHiddenMs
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
