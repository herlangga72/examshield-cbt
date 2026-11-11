import assert from 'node:assert/strict';
import test from 'node:test';
import { clearAll, consume, rateKey, reset } from '../src/lib/server/rate-limit.js';

test('rate limit allows the configured number of requests, then blocks', () => {
	clearAll();
	const key = 'login:127.0.0.1';

	for (let i = 0; i < 3; i += 1) {
		const result = consume(key, 3, 60_000);
		assert.equal(result.allowed, true);
		assert.equal(result.remaining, 2 - i);
	}

	const blocked = consume(key, 3, 60_000);
	assert.equal(blocked.allowed, false);
	assert.equal(blocked.remaining, 0);
	assert.ok(blocked.retryAfter >= 1 && blocked.retryAfter <= 60);
});

test('a successful login reset clears the bucket immediately', () => {
	clearAll();
	const key = 'login:127.0.0.1';

	consume(key, 1, 60_000);
	assert.equal(consume(key, 1, 60_000).allowed, false);

	reset(key);
	assert.equal(consume(key, 1, 60_000).allowed, true);
});

test('separate rate keys do not share counters', () => {
	clearAll();

	assert.equal(consume(rateKey('10.0.0.1', 'login'), 1, 60_000).allowed, true);
	assert.equal(consume(rateKey('10.0.0.2', 'login'), 1, 60_000).allowed, true);
	assert.equal(consume(rateKey('10.0.0.1', 'login'), 1, 60_000).allowed, false);
});

test('the window expires and the counter starts over', async () => {
	clearAll();
	const key = 'pin:192.168.1.5';

	assert.equal(consume(key, 1, 25).allowed, true);
	assert.equal(consume(key, 1, 25).allowed, false);

	await new Promise((resolve) => setTimeout(resolve, 40));
	assert.equal(consume(key, 1, 25).allowed, true);
});

test('rateKey scopes by address and surviving unknown addresses', () => {
	assert.equal(rateKey('10.0.0.1', 'login'), 'login:10.0.0.1');
	assert.equal(rateKey('', 'login'), 'login:unknown');
});
