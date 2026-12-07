import assert from 'node:assert/strict';
import test from 'node:test';
import { formatDuration, secondsRemaining } from '../src/lib/features/exams/exam-timer.js';

test('formatDuration renders hours, minutes and seconds', () => {
	assert.equal(formatDuration(0), '00:00:00');
	assert.equal(formatDuration(59), '00:00:59');
	assert.equal(formatDuration(60), '00:01:00');
	assert.equal(formatDuration(3661), '01:01:01');
	assert.equal(formatDuration(36000), '10:00:00');
});

test('formatDuration clamps negative and fractional input', () => {
	assert.equal(formatDuration(-5), '00:00:00');
	assert.equal(formatDuration(61.9), '00:01:01');
});

test('secondsRemaining rounds up and clamps at zero', () => {
	assert.equal(secondsRemaining(1_000_000, 1_000_000), 0);
	assert.equal(secondsRemaining(1_001_000, 1_000_000), 1);
	assert.equal(secondsRemaining(1_001_001, 1_000_000), 2);
	assert.equal(secondsRemaining(1_000_000, 1_002_000), 0);
});

test('secondsRemaining defaults to the real clock', () => {
	const now = Date.now();
	assert.equal(secondsRemaining(now + 10_000), 10);
	assert.equal(secondsRemaining(now - 10_000), 0);
});

test('a throttled tick still reports the correct time from the deadline', () => {
	// Simulate a phone backgrounding the page for two minutes: no interval
	// ticks happen, then one tick runs. A decrement-based timer would be 120
	// seconds behind; a deadline-based timer is exact.
	const start = 1_700_000_000_000;
	const deadline = start + 30 * 60 * 1000;

	const beforeBackground = secondsRemaining(deadline, start + 60_000);
	assert.equal(beforeBackground, 29 * 60);

	const afterBackground = secondsRemaining(deadline, start + 180_000);
	assert.equal(afterBackground, 27 * 60);
});
