import assert from 'node:assert/strict';
import test from 'node:test';
import {
	MAX_REVISION_PAGES,
	pollRevisionFeed,
	revisionAttemptsQuery
} from '../src/lib/features/monitoring/revision-feed.js';

/** @param {any[]} pages */
function scriptedRequest(pages) {
	/** @type {string[]} */
	const calls = [];
	return {
		calls,
		/** @param {string} url */
		async request(url) {
			calls.push(url);
			const page = pages.shift();
			assert.ok(page, `unexpected revision request: ${url}`);
			if (page instanceof Error) throw page;
			return page;
		}
	};
}

/** @param {Record<string, any>} overrides */
function attempt(overrides = {}) {
	return {
		id: 'attempt_1',
		status: 'active',
		createdAt: '2026-11-15T04:00:00.000Z',
		updatedAt: '2026-11-15T04:00:00.000Z',
		...overrides
	};
}

test('revision queries use the additive contract and never status=open', () => {
	assert.equal(
		revisionAttemptsQuery(),
		'/api/attempts?revisionFull=1&limit=500'
	);
	assert.equal(
		revisionAttemptsQuery({ revision: 0 }),
		'/api/attempts?revision=0&limit=500'
	);
	assert.equal(
		revisionAttemptsQuery({ revision: 12, limit: 2000 }),
		'/api/attempts?revision=12&limit=500'
	);
	assert.equal(
		revisionAttemptsQuery({ cursor: 'opaque-token' }),
		'/api/attempts?cursor=opaque-token'
	);
	for (const query of [
		revisionAttemptsQuery(),
		revisionAttemptsQuery({ revision: 3 }),
		revisionAttemptsQuery({ cursor: 'opaque-token' })
	]) {
		assert.doesNotMatch(query, /status=open/);
	}
});

test('a full snapshot drains every page before exposing the watermark', async () => {
	const request = scriptedRequest([
		{
			attempts: [attempt({ id: 'a' }), attempt({ id: 'b' })],
			serverNow: 1000,
			mode: 'full',
			nextCursor: 'cursor-1',
			// A truncated page must never be treated as the final watermark.
			nextRevision: 99
		},
		{
			attempts: [attempt({ id: 'c' })],
			serverNow: 1001,
			mode: 'full',
			nextCursor: 'cursor-2'
		},
		{
			attempts: [attempt({ id: 'd', status: 'finished' })],
			serverNow: 1002,
			mode: 'full',
			nextRevision: 7
		}
	]);

	const result = await pollRevisionFeed({
		request: request.request,
		revision: null,
		keep: (value) => value.status === 'active'
	});

	assert.deepEqual(request.calls, [
		'/api/attempts?revisionFull=1&limit=500',
		'/api/attempts?cursor=cursor-1',
		'/api/attempts?cursor=cursor-2'
	]);
	assert.equal(result.pages, 3);
	assert.equal(result.revision, 7);
	assert.equal(result.serverNow, 1002);
	assert.deepEqual(
		result.attempts.map((value) => value.id).sort(),
		['a', 'b', 'c']
	);
});

test('an incomplete drain never yields a persistable watermark', async () => {
	const request = scriptedRequest([
		{ attempts: [attempt()], serverNow: 1, mode: 'full', nextCursor: 'cursor-1' }
	]);

	await assert.rejects(
		pollRevisionFeed({ request: request.request, maxPages: 1 }),
		/revision pagination exceeded/i
	);
	assert.equal(MAX_REVISION_PAGES > 1, true);
});

test('a delta applies equal and regressed wall-clock updates and removes finished rows', async () => {
	const current = [
		attempt({
			id: 'a',
			createdAt: '2026-11-15T04:00:01.000Z',
			updatedAt: '2026-11-15T04:00:00.000Z',
			violations: 1
		}),
		attempt({
			id: 'b',
			createdAt: '2026-11-15T04:00:02.000Z',
			updatedAt: '2026-11-15T04:00:00.000Z'
		})
	];

	const request = scriptedRequest([
		{
			attempts: [
				attempt({
					id: 'a',
					createdAt: '2026-11-15T04:00:01.000Z',
					// The host clock moved backwards, but revision 2 still delivers it.
					updatedAt: '2026-11-15T03:00:00.000Z',
					violations: 4
				}),
				attempt({
					id: 'b',
					createdAt: '2026-11-15T04:00:02.000Z',
					status: 'finished',
					updatedAt: '2026-11-15T03:00:00.000Z'
				})
			],
			serverNow: 2000,
			mode: 'delta',
			nextRevision: 2
		}
	]);

	const result = await pollRevisionFeed({
		request: request.request,
		current,
		revision: 1,
		keep: (value) => value.status === 'active'
	});

	assert.equal(request.calls[0], '/api/attempts?revision=1&limit=500');
	assert.equal(result.revision, 2);
	assert.equal(result.attempts.length, 1);
	assert.equal(result.attempts[0].id, 'a');
	assert.equal(result.attempts[0].violations, 4);
	assert.equal(result.attempts[0].updatedAt, '2026-11-15T03:00:00.000Z');

	// An equal timestamp that carries a new revision must also be applied.
	const equalRequest = scriptedRequest([
		{
			attempts: [
				attempt({
					id: 'a',
					createdAt: '2026-11-15T04:00:01.000Z',
					updatedAt: '2026-11-15T03:00:00.000Z',
					violations: 5
				})
			],
			serverNow: 2001,
			mode: 'delta',
			nextRevision: 3
		}
	]);
	const equal = await pollRevisionFeed({
		request: equalRequest.request,
		current: result.attempts,
		revision: result.revision,
		keep: () => true
	});
	assert.equal(equal.revision, 3);
	assert.equal(equal.attempts[0].violations, 5);
});

test('a full refresh replaces stale rows after a reset', async () => {
	const current = [attempt({ id: 'stale', createdAt: '2026-11-15T04:00:03.000Z' })];
	const request = scriptedRequest([
		{
			attempts: [attempt({ id: 'fresh', createdAt: '2026-11-15T05:00:00.000Z' })],
			serverNow: 3000,
			mode: 'full',
			nextRevision: 0
		}
	]);

	const result = await pollRevisionFeed({
		request: request.request,
		current,
		revision: 4,
		full: true
	});

	assert.equal(request.calls[0], '/api/attempts?revisionFull=1&limit=500');
	assert.deepEqual(
		result.attempts.map((value) => value.id),
		['fresh']
	);
	// A fresh snapshot may legitimately reset the watermark to a lower value.
	assert.equal(result.revision, 0);
});

test('a backwards delta watermark triggers a full snapshot', async () => {
	const request = scriptedRequest([
		{
			attempts: [],
			serverNow: 4000,
			mode: 'delta',
			nextRevision: 2
		},
		{
			attempts: [attempt({ id: 'after-reset' })],
			serverNow: 4001,
			mode: 'full',
			nextRevision: 1
		}
	]);

	const result = await pollRevisionFeed({
		request: request.request,
		revision: 5
	});

	assert.equal(request.calls[0], '/api/attempts?revision=5&limit=500');
	assert.equal(request.calls[1], '/api/attempts?revisionFull=1&limit=500');
	assert.deepEqual(
		result.attempts.map((value) => value.id),
		['after-reset']
	);
	assert.equal(result.revision, 1);
});

test('a reported consistency gap retries as a full snapshot', async () => {
	const request = scriptedRequest([
		{
			attempts: [],
			serverNow: 5000,
			mode: 'delta',
			gap: { reason: 'insert-below-watermark' }
		},
		{
			attempts: [attempt({ id: 'recovered' })],
			serverNow: 5001,
			mode: 'full',
			nextRevision: 8
		}
	]);

	const result = await pollRevisionFeed({
		request: request.request,
		revision: 7
	});

	assert.equal(request.calls[1], '/api/attempts?revisionFull=1&limit=500');
	assert.equal(result.revision, 8);
	assert.deepEqual(
		result.attempts.map((value) => value.id),
		['recovered']
	);
});

test('a server without the revision fields still returns a usable snapshot', async () => {
	const request = scriptedRequest([
		{
			attempts: [attempt({ id: 'active' }), attempt({ id: 'done', status: 'finished' })],
			serverNow: 6000,
			mode: 'full',
			nextSince: '2026-11-15T04:00:00.000Z'
		}
	]);

	const result = await pollRevisionFeed({
		request: request.request,
		keep: (value) => value.status === 'active'
	});

	assert.equal(result.legacy, true);
	assert.equal(result.revision, null);
	assert.deepEqual(
		result.attempts.map((value) => value.id),
		['active']
	);
});

test('a repeated cursor fails closed instead of looping forever', async () => {
	const request = scriptedRequest([
		{
			attempts: [attempt()],
			serverNow: 7000,
			mode: 'full',
			nextCursor: 'cursor-1'
		},
		{
			attempts: [attempt({ id: 'attempt_2' })],
			serverNow: 7001,
			mode: 'full',
			nextCursor: 'cursor-1'
		}
	]);

	await assert.rejects(
		pollRevisionFeed({ request: request.request }),
		/revision cursor repeated/i
	);
});
