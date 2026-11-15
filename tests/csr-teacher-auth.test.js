import assert from 'node:assert/strict';
import test from 'node:test';
import { load as layoutLoad } from '../src/routes/teacher/+layout.js';
import { load as loginLoad } from '../src/routes/teacher/login/+page.js';

/** @param {unknown} body @param {number} [status] */
function jsonResponse(body, status = 200) {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

/**
 * Build a load event whose fetch records requests and delegates to `handler`.
 * @param {(url: string, init?: RequestInit) => Response | Error} handler
 * @param {string} [pathname]
 * @param {string} [search]
 */
function fakeEvent(handler, pathname = '/teacher', search = '') {
	/** @type {Array<{ url: string, init: RequestInit | undefined }>} */
	const calls = [];
	const event = {
		url: new URL(`http://localhost${pathname}${search}`),
		/** @param {string} url @param {RequestInit} [init] */
		async fetch(url, init) {
			calls.push({ url, init });
			const result = handler(url, init);
			if (result instanceof Error) throw result;
			return result;
		}
	};
	return { calls, event };
}

/**
 * Await a load that must redirect.
 * @param {Promise<unknown>} promise
 * @param {number} status
 * @param {string} location
 */
async function expectRedirect(promise, status, location) {
	/** @type {any} */
	let caught;
	try {
		await promise;
	} catch (error) {
		caught = error;
	}
	assert.ok(caught, `expected redirect to ${location}`);
	assert.equal(caught.status, status);
	assert.equal(caught.location, location);
}

test('layout memakai GET /api/session dan mengembalikan user guru yang aman', async () => {
	const { calls, event } = fakeEvent(() =>
		jsonResponse({
			user: {
				id: 'acc_1',
				username: 'guru',
				role: 'teacher',
				passwordHash: '$argon2id$secret',
				sessionVersion: 7
			}
		})
	);

	const data = await layoutLoad(event);

	assert.equal(calls.length, 1);
	assert.equal(calls[0].url, '/api/session');
	assert.equal(calls[0].init?.method, 'GET');
	assert.deepEqual(data, {
		user: { id: 'acc_1', username: 'guru', role: 'teacher' },
		loginScreen: false,
		pathname: '/teacher'
	});
});

test('layout mengizinkan superadmin seperti perilaku server lama', async () => {
	const { event } = fakeEvent(() =>
		jsonResponse({ user: { id: 'acc_admin', username: 'admin', role: 'superadmin' } })
	);

	const data = await layoutLoad(event);

	assert.equal(data.loginScreen, false);
	assert.equal(data.user?.role, 'superadmin');
});

test('layout menolak sesi siswa pada rute guru dengan redirect login dan next lokal', async () => {
	const { event } = fakeEvent(
		() => jsonResponse({ user: { id: 'acc_student', username: 'siswa', role: 'student' } }),
		'/teacher/monitoring',
		'?status=open'
	);

	await expectRedirect(
		layoutLoad(event),
		303,
		'/teacher/login?next=%2Fteacher%2Fmonitoring%3Fstatus%3Dopen'
	);
});

test('layout mengarahkan tamu dari rute guru ke login dengan next terenkode', async () => {
	const { event } = fakeEvent(
		() => jsonResponse({ user: null }),
		'/teacher/monitoring',
		'?status=open'
	);

	await expectRedirect(
		layoutLoad(event),
		303,
		'/teacher/login?next=%2Fteacher%2Fmonitoring%3Fstatus%3Dopen'
	);
});

test('layout menampilkan layar login untuk tamu tanpa redirect', async () => {
	const { event } = fakeEvent(() => jsonResponse({ user: null }), '/teacher/login');

	const data = await layoutLoad(event);

	assert.deepEqual(data, { user: null, loginScreen: true, pathname: '/teacher/login' });
});

test('layout mengarahkan guru yang sudah masuk menjauh dari layar login', async () => {
	const { event } = fakeEvent(
		() => jsonResponse({ user: { id: 'acc_1', username: 'guru', role: 'teacher' } }),
		'/teacher/login',
		'?next=%2Fteacher%2Fexams'
	);

	await expectRedirect(layoutLoad(event), 303, '/teacher');
});

test('layout menolak payload sesi yang tidak valid sebagai tamu', async () => {
	const invalidUsers = [null, 'teacher', { username: 'guru' }, { role: 'teacher' }];

	for (const user of invalidUsers) {
		const { event } = fakeEvent(() => jsonResponse({ user }), '/teacher/exams');
		await expectRedirect(
			layoutLoad(event),
			303,
			'/teacher/login?next=%2Fteacher%2Fexams'
		);
	}
});

test('layout mempertahankan perilaku backend lama saat GET /api/session belum ada', async () => {
	const legacyTeacher = fakeEvent((url) => {
		if (url === '/api/session') return jsonResponse({ message: 'Not found' }, 404);
		if (url === '/api/settings') return jsonResponse({ settings: {} });
		return jsonResponse({ message: 'Not found' }, 404);
	});

	const data = await layoutLoad(legacyTeacher.event);

	assert.deepEqual(
		legacyTeacher.calls.map((call) => call.url),
		['/api/session', '/api/settings']
	);
	assert.equal(data.loginScreen, false);
	assert.equal(data.user?.role, 'teacher');

	const legacyGuest = fakeEvent((url) => {
		if (url === '/api/session') return jsonResponse({ message: 'Not found' }, 404);
		return jsonResponse({ message: 'Akses guru diperlukan.' }, 401);
	});

	await expectRedirect(
		layoutLoad(legacyGuest.event),
		303,
		'/teacher/login?next=%2Fteacher'
	);
});

test('layout memperlakukan kegagalan jaringan sebagai tamu yang aman', async () => {
	const originalWarn = console.warn;
	const warnings = [];
	console.warn = (...args) => warnings.push(args.map(String).join(' '));
	try {
		const { event } = fakeEvent(() => new Error('ECONNREFUSED 10.0.0.1'));

		await expectRedirect(layoutLoad(event), 303, '/teacher/login?next=%2Fteacher');
		assert.doesNotMatch(warnings.join(' '), /ECONNREFUSED|10\.0\.0\.1/);
	} finally {
		console.warn = originalWarn;
	}
});

test('login load memakai next lokal yang aman', () => {
	const cases = [
		['/teacher', '/teacher'],
		['/teacher/monitoring?status=open', '/teacher/monitoring?status=open'],
		['/teacher/exams#list', '/teacher/exams#list'],
		['/admin', '/teacher'],
		['//evil.example', '/teacher'],
		['https://evil.example/teacher', '/teacher'],
		['/teacher/../admin', '/teacher'],
		['/teacher/./exams', '/teacher'],
		['/teacherx', '/teacher'],
		['/teacher/\r\nSet-Cookie:x', '/teacher']
	];

	for (const [input, expected] of cases) {
		const url = new URL(`http://localhost/teacher/login?next=${encodeURIComponent(input)}`);
		assert.deepEqual(loginLoad({ url }), { next: expected }, `next=${input}`);
	}
});

test('login load memakai /teacher saat next tidak ada atau bukan string', () => {
	assert.deepEqual(loginLoad({ url: new URL('http://localhost/teacher/login') }), {
		next: '/teacher'
	});
});
