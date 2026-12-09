import assert from 'node:assert/strict';
import test from 'node:test';
import { load } from '../src/routes/+page.js';

const DEFAULT_POLICY = {
	strikesBeforeLockdown: 3,
	awayIgnoreMs: 1200,
	awayLockMs: 6000,
	maxViolationReasonLength: 200,
	attemptResumeGraceMs: 1500,
	violationDedupeMs: 3000
};

/**
 * Build a minimal load event whose provided fetch records the request and
 * returns the supplied response.
 * @param {Response | Error} result
 */
function fakeEvent(result) {
	/** @type {Array<{ url: string, init: RequestInit | undefined }>} */
	const calls = [];
	return {
		calls,
		event: {
			/** @param {string} url @param {RequestInit} [init] */
			async fetch(url, init) {
				calls.push({ url, init });
				if (result instanceof Error) throw result;
				return result;
			}
		}
	};
}

/** @param {unknown} body @param {number} [status] */
function jsonResponse(body, status = 200) {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

test('memuat daftar ujian dan kebijakan dari satu GET /api/bootstrap', async () => {
	const exams = [
		{
			id: 'exam_1',
			subject: 'Matematika',
			date: '2026-11-16',
			startTime: '08:00',
			endTime: '10:00',
			duration: 120,
			hasForm: true
		}
	];
	const policy = { ...DEFAULT_POLICY, strikesBeforeLockdown: 4 };
	const { event, calls } = fakeEvent(jsonResponse({ exams, policy }));

	const data = await load(event);

	assert.equal(calls.length, 1);
	assert.equal(calls[0].url, '/api/bootstrap');
	assert.equal(calls[0].init?.method, 'GET');
	assert.deepEqual(data, { exams, policy });
});

test('hanya meneruskan field publik dan tidak membocorkan PIN, URL, atau flag guru', async () => {
	const { event } = fakeEvent(
		jsonResponse({
			exams: [
				{
					id: 'exam_1',
					subject: 'Fisika',
					date: '2026-11-16',
					startTime: '10:00',
					endTime: '12:00',
					duration: 120,
					hasForm: false,
					pin: '123456',
					url: 'https://docs.google.com/forms/d/secret',
					usesGlobalUrl: false
				}
			]
		})
	);

	const data = await load(event);

	assert.deepEqual(data.exams, [
		{
			id: 'exam_1',
			subject: 'Fisika',
			date: '2026-11-16',
			startTime: '10:00',
			endTime: '12:00',
			duration: 120,
			hasForm: false
		}
	]);
});

test('respons gagal tidak diteruskan dan tidak membocorkan isi respons', async () => {
	const originalWarn = console.warn;
	/** @type {string[]} */
	const warnings = [];
	console.warn = (...args) => warnings.push(args.map(String).join(' '));
	try {
		const { event } = fakeEvent(
			jsonResponse(
				{
					message: 'internal error',
					token: 'TURSO_AUTH_TOKEN=super-secret',
					stack: 'SESSION_SECRET=super-secret'
				},
				500
			)
		);

		const data = await load(event);

		assert.deepEqual(data, { exams: [], policy: DEFAULT_POLICY });
		assert.doesNotMatch(JSON.stringify(data), /super-secret|TURSO|SESSION_SECRET/);
		assert.doesNotMatch(warnings.join(' '), /super-secret|TURSO|SESSION_SECRET/);
	} finally {
		console.warn = originalWarn;
	}
});

test('kegagalan jaringan menghasilkan daftar kosong yang aman', async () => {
	const originalWarn = console.warn;
	console.warn = () => {};
	try {
		const { event } = fakeEvent(new Error('ECONNREFUSED 10.0.0.1'));

		const data = await load(event);

		assert.deepEqual(data, { exams: [], policy: DEFAULT_POLICY });
	} finally {
		console.warn = originalWarn;
	}
});

test('payload JSON rusak atau bukan array tidak membuat load gagal', async () => {
	const originalWarn = console.warn;
	console.warn = () => {};
	try {
		const broken = await load(fakeEvent(new Response('<html>secret</html>', { status: 200 })).event);
		assert.deepEqual(broken, { exams: [], policy: DEFAULT_POLICY });

		const notArray = await load(fakeEvent(jsonResponse({ exams: 'nope' })).event);
		assert.deepEqual(notArray, { exams: [], policy: DEFAULT_POLICY });
	} finally {
		console.warn = originalWarn;
	}
});
