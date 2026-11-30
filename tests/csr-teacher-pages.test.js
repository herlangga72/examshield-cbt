import assert from 'node:assert/strict';
import test from 'node:test';
import { load as adminLoad } from '../src/routes/admin/+page.js';
import { load as dashboardLoad } from '../src/routes/teacher/+page.js';
import { load as examsLoad } from '../src/routes/teacher/exams/+page.js';
import { load as monitoringLoad } from '../src/routes/teacher/monitoring/+page.js';
import { load as settingsLoad } from '../src/routes/teacher/settings/+page.js';
import { load as violationsLoad } from '../src/routes/teacher/violations/+page.js';

/**
 * @param {unknown} body
 * @param {number} [status]
 */
function jsonResponse(body, status = 200) {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

/**
 * Build a universal load event whose fetch records every same-origin request.
 * @param {(url: string, init?: RequestInit) => Response | Error} handler
 */
function fakeEvent(handler) {
	/** @type {Array<{ url: string, init: RequestInit | undefined }>} */
	const calls = [];
	const event = {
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
 * Silence and capture the warning channel for failure tests.
 * @param {(warnings: string[]) => Promise<void>} run
 */
async function captureWarnings(run) {
	const originalWarn = console.warn;
	/** @type {string[]} */
	const warnings = [];
	console.warn = (...args) => warnings.push(args.map(String).join(' '));
	try {
		await run(warnings);
	} finally {
		console.warn = originalWarn;
	}
}

const POLICY = {
	strikesBeforeLockdown: 3,
	awayIgnoreMs: 1200,
	awayLockMs: 6000,
	maxViolationReasonLength: 200,
	attemptResumeGraceMs: 1500,
	violationDedupeMs: 3000
};

test('admin load memakai GET /api/admin/bootstrap dan hanya meneruskan field aman', async () => {
	const { calls, event } = fakeEvent(() =>
		jsonResponse({
			user: {
				id: 'acc_admin',
				username: 'admin',
				role: 'superadmin',
				passwordHash: '$argon2id$secret',
				sessionVersion: 9
			},
			accounts: [
				{
					id: 'acc_1',
					username: 'guru',
					role: 'teacher',
					active: true,
					createdAt: '2026-11-15T00:00:00.000Z',
					updatedAt: '2026-11-15T00:00:00.000Z',
					passwordHash: '$argon2id$secret',
					sessionVersion: 4
				}
			],
			settings: {
				googleFormUrl: 'https://docs.google.com/forms/d/e/synthetic/viewform',
				webhookUrl: 'https://script.google.com/macros/s/synthetic/exec',
				initialized: true,
				updatedAt: '2026-11-15T00:00:00.000Z'
			},
			database: {
				driver: 'file',
				dataDir: '/tmp/examshield',
				driverOverride: 'file',
				firebaseConfigured: false,
				projectId: 'synthetic-project',
				serviceAccount: '{"private_key":"secret"}'
			}
		})
	);

	const data = await adminLoad(event);

	assert.equal(calls.length, 1);
	assert.equal(calls[0].url, '/api/admin/bootstrap');
	assert.equal(calls[0].init?.method, 'GET');
	assert.deepEqual(data, {
		user: { id: 'acc_admin', username: 'admin', role: 'superadmin' },
		accounts: [
			{
				id: 'acc_1',
				username: 'guru',
				role: 'teacher',
				assignedRoom: '',
				active: true,
				createdAt: '2026-11-15T00:00:00.000Z',
				updatedAt: '2026-11-15T00:00:00.000Z'
			}
		],
		settings: {
			googleFormUrl: 'https://docs.google.com/forms/d/e/synthetic/viewform',
			webhookUrl: 'https://script.google.com/macros/s/synthetic/exec'
		},
		database: {
			driver: 'file',
			dataDir: '/tmp/examshield',
			driverOverride: 'file',
			firebaseConfigured: false,
			projectId: 'synthetic-project'
		}
	});
	assert.doesNotMatch(JSON.stringify(data), /argon2|sessionVersion|private_key|serviceAccount/);
});

test('admin load mempertahankan bentuk non-superadmin yang kosong', async () => {
	const { event } = fakeEvent(() =>
		jsonResponse({
			user: { id: 'acc_1', username: 'guru', role: 'teacher' },
			accounts: [],
			settings: null,
			database: null
		})
	);

	const data = await adminLoad(event);

	assert.deepEqual(data, {
		user: { id: 'acc_1', username: 'guru', role: 'teacher' },
		accounts: [],
		settings: null,
		database: null
	});
});

test('admin load gagal tertutup saat bootstrap tidak tersedia', async () => {
	await captureWarnings(async (warnings) => {
		for (const result of [
			jsonResponse({ message: 'internal', token: 'TURSO_AUTH_TOKEN=super-secret' }, 500),
			new Error('ECONNREFUSED 10.0.0.1')
		]) {
			const { event } = fakeEvent(() => result);
			const data = await adminLoad(event);
			assert.deepEqual(data, {
				user: null,
				accounts: [],
				settings: null,
				database: null
			});
			assert.doesNotMatch(JSON.stringify(data), /super-secret|TURSO|10\.0\.0\.1/);
		}
		assert.doesNotMatch(warnings.join(' '), /super-secret|TURSO|10\.0\.0\.1/);
	});
});

test('dashboard load memakai GET /api/teacher/dashboard dan membersihkan payload', async () => {
	const dashboard = {
		stats: {
			activeCount: 1,
			finishedToday: 2,
			expiredCount: 0,
			violationsToday: 3,
			completionRate: 67,
			internal: 'drop-me'
		},
		attentionAttempts: [
			{
				id: 'attempt_1',
				examId: 'exam_1',
				subject: 'Matematika',
				studentName: 'Siswa Satu',
				nisn: '0001',
				status: 'active',
				deadline: 1760000000000,
				remainingSeconds: 120,
				strikes: 2,
				violations: 3,
				endedAt: null,
				clientId: 'device-secret'
			}
		],
		activeAttempts: [],
		examProgress: [
			{
				examId: 'exam_1',
				subject: 'Matematika',
				date: '2026-11-15',
				startTime: '08:00',
				endTime: '10:00',
				examMissing: false,
				active: 1,
				finished: 2,
				expired: 0,
				total: 3,
				completionRate: 67,
				extra: 'drop-me'
			}
		],
		todayExams: [
			{
				examId: 'exam_1',
				subject: 'Matematika',
				startTime: '08:00',
				endTime: '10:00',
				duration: 120,
				state: 'running',
				pin: '1234'
			}
		],
		recentLogs: [
			{
				id: 'log_1',
				kind: 'violation',
				studentName: 'Siswa Satu',
				nisn: '0001',
				subject: 'Matematika',
				violationType: 'Pindah tab',
				timestamp: '15/11/2026 09.00.00',
				createdAt: '2026-11-15T02:00:00.000Z',
				attemptId: 'attempt_1'
			}
		],
		today: '2026-11-15',
		serverNow: 1760000000000,
		secret: 'drop-me'
	};
	const { calls, event } = fakeEvent(() =>
		jsonResponse({ dashboard, serverNow: 1760000000000, today: '2026-11-15' })
	);

	const data = await dashboardLoad(event);

	assert.equal(calls[0].url, '/api/teacher/dashboard');
	assert.equal(calls[0].init?.method, 'GET');
	assert.deepEqual(data, {
		dashboard: {
			stats: {
				activeCount: 1,
				finishedToday: 2,
				expiredCount: 0,
				violationsToday: 3,
				completionRate: 67
			},
			attentionAttempts: [
				{
					id: 'attempt_1',
					examId: 'exam_1',
					subject: 'Matematika',
					studentName: 'Siswa Satu',
					nisn: '0001',
					status: 'active',
					deadline: 1760000000000,
					remainingSeconds: 120,
					strikes: 2,
					violations: 3,
					endedAt: null
				}
			],
			activeAttempts: [],
			examProgress: [
				{
					examId: 'exam_1',
					subject: 'Matematika',
					date: '2026-11-15',
					startTime: '08:00',
					endTime: '10:00',
					examMissing: false,
					active: 1,
					finished: 2,
					expired: 0,
					total: 3,
					completionRate: 67
				}
			],
			todayExams: [
				{
					examId: 'exam_1',
					subject: 'Matematika',
					startTime: '08:00',
					endTime: '10:00',
					duration: 120,
					state: 'running'
				}
			],
			recentLogs: [
				{
					id: 'log_1',
					kind: 'violation',
					studentName: 'Siswa Satu',
					nisn: '0001',
					subject: 'Matematika',
					violationType: 'Pindah tab',
					timestamp: '15/11/2026 09.00.00',
					createdAt: '2026-11-15T02:00:00.000Z'
				}
			],
			today: '2026-11-15',
			serverNow: 1760000000000
		},
		serverNow: 1760000000000,
		today: '2026-11-15'
	});
	assert.doesNotMatch(JSON.stringify(data), /clientId|device-secret|drop-me|1234/);
});

test('dashboard load menghasilkan dashboard kosong yang aman saat gagal', async () => {
	await captureWarnings(async () => {
		for (const result of [
			jsonResponse({ message: 'unauthorized' }, 401),
			jsonResponse({ dashboard: 'nope' }, 200),
			new Error('offline')
		]) {
			const { event } = fakeEvent(() => result);
			const data = await dashboardLoad(event);
			assert.deepEqual(data.dashboard.stats, {
				activeCount: 0,
				finishedToday: 0,
				expiredCount: 0,
				violationsToday: 0,
				completionRate: 0
			});
			assert.deepEqual(data.dashboard.attentionAttempts, []);
			assert.deepEqual(data.dashboard.activeAttempts, []);
			assert.deepEqual(data.dashboard.examProgress, []);
			assert.deepEqual(data.dashboard.todayExams, []);
			assert.deepEqual(data.dashboard.recentLogs, []);
			assert.equal(typeof data.serverNow, 'number');
			assert.equal(typeof data.today, 'string');
		}
	});
});

test('monitoring load memakai GET /api/teacher/monitoring dengan attempt yang diizinkan', async () => {
	const attempt = {
		id: 'attempt_1',
		examId: 'exam_1',
		subject: 'Matematika',
		studentName: 'Siswa Satu',
		nisn: 'XII-TKJ-01',
		examRoom: '3',
		status: 'active',
		deadline: 1760000000000,
		remainingSeconds: 120,
		violations: 1,
		strikes: 1,
		unlockCount: 0,
		extensionCount: 1,
		endedAt: null,
		exitReason: null,
		startedAt: '2026-11-15T02:00:00.000Z',
		createdAt: '2026-11-15T02:00:00.000Z',
		updatedAt: '2026-11-15T02:00:05.000Z',
		resumeCount: 0,
		extendedMs: 60000,
		lastExtendedAt: '2026-11-15T02:00:00.000Z',
		lastExtensionReason: 'Koneksi terputus',
		locked: false,
		unlockCode: '123456',
		lastViolationAt: '2026-11-15T02:00:04.000Z',
		lastViolationReason: 'Pindah tab',
		clientId: 'device-secret',
		passwordHash: '$argon2id$secret'
	};
	const { calls, event } = fakeEvent(() =>
		jsonResponse({ active: [attempt], serverNow: 1760000000000 })
	);

	const data = await monitoringLoad(event);

	assert.equal(calls[0].url, '/api/teacher/monitoring');
	assert.equal(calls[0].init?.method, 'GET');
	const {
		clientId: _clientId,
		passwordHash: _passwordHash,
		...allowed
	} = attempt;
	assert.deepEqual(data, { active: [allowed], serverNow: 1760000000000, initialRoom: 'all' });
	assert.doesNotMatch(JSON.stringify(data), /device-secret|argon2/);
});

test('monitoring load kosong dan aman saat gagal', async () => {
	await captureWarnings(async () => {
		for (const result of [
			jsonResponse({ message: 'unauthorized' }, 401),
			jsonResponse({ active: 'nope', serverNow: 1 }, 200),
			new Error('offline')
		]) {
			const data = await monitoringLoad(fakeEvent(() => result).event);
			assert.deepEqual(data.active, []);
			assert.equal(typeof data.serverNow, 'number');
		}
	});
});

test('exams load memakai GET /api/teacher/exams dan mempertahankan field guru', async () => {
	const exams = [
		{
			id: 'exam_1',
			subject: 'Matematika',
			date: '2026-11-15',
			startTime: '08:00',
			endTime: '10:00',
			duration: 120,
			hasForm: true,
			pin: '1234',
			url: '',
			usesGlobalUrl: true,
			studentName: 'drop-me'
		}
	];
	const { calls, event } = fakeEvent(() =>
		jsonResponse({ exams, today: '2026-11-15', serverNow: 1760000000000 })
	);

	const data = await examsLoad(event);

	assert.equal(calls[0].url, '/api/teacher/exams');
	assert.deepEqual(data, {
		exams: [
			{
				id: 'exam_1',
				subject: 'Matematika',
				date: '2026-11-15',
				startTime: '08:00',
				endTime: '10:00',
				duration: 120,
				hasForm: true,
				pin: '1234',
				url: '',
				usesGlobalUrl: true
			}
		],
		today: '2026-11-15'
	});
});

test('exams load gagal tertutup saat data tidak tersedia', async () => {
	await captureWarnings(async () => {
		for (const result of [
			jsonResponse({ message: 'unauthorized' }, 401),
			jsonResponse({ exams: 'nope' }, 200),
			new Error('offline')
		]) {
			const data = await examsLoad(fakeEvent(() => result).event);
			assert.deepEqual(data.exams, []);
			assert.equal(typeof data.today, 'string');
		}
	});
});

test('settings load hanya meneruskan webhookUrl dan policy', async () => {
	const { calls, event } = fakeEvent(() =>
		jsonResponse({
			settings: {
				webhookUrl: 'https://script.google.com/macros/s/synthetic/exec',
				googleFormUrl: 'https://docs.google.com/forms/d/e/secret/viewform',
				initialized: true,
				updatedAt: '2026-11-15T00:00:00.000Z'
			},
			policy: { ...POLICY, secret: 'drop-me' }
		})
	);

	const data = await settingsLoad(event);

	assert.equal(calls[0].url, '/api/teacher/settings');
	assert.deepEqual(data, {
		settings: { webhookUrl: 'https://script.google.com/macros/s/synthetic/exec' },
		policy: POLICY
	});
	assert.doesNotMatch(JSON.stringify(data), /googleFormUrl|initialized|updatedAt|drop-me/);
});

test('settings load gagal tertutup saat endpoint gagal', async () => {
	await captureWarnings(async () => {
		for (const result of [
			jsonResponse({ message: 'unauthorized' }, 401),
			jsonResponse({ settings: 'nope' }, 200),
			new Error('offline')
		]) {
			const data = await settingsLoad(fakeEvent(() => result).event);
			assert.deepEqual(data.settings, { webhookUrl: '' });
			assert.deepEqual(data.policy, POLICY);
		}
	});
});

test('violations load memakai GET /api/teacher/violations dan hanya meneruskan field log', async () => {
	const logs = [
		{
			id: 'log_1',
			createdAt: '2026-11-15T02:00:00.000Z',
			timestamp: '15/11/2026 09.00.00',
			studentName: 'Siswa Satu',
			nisn: '0001',
			subject: 'Matematika',
			violationType: 'Pindah tab',
			totalViolations: 1,
			kind: 'violation',
			attemptId: 'attempt_1',
			detail: 'drop-me',
			clientId: 'device-secret'
		}
	];
	const { calls, event } = fakeEvent(() =>
		jsonResponse({ logs, logLimit: 500, truncated: true, extra: 'drop-me' })
	);

	const data = await violationsLoad(event);

	assert.equal(calls[0].url, '/api/teacher/violations');
	assert.deepEqual(data, {
		logs: [
			{
				id: 'log_1',
				createdAt: '2026-11-15T02:00:00.000Z',
				timestamp: '15/11/2026 09.00.00',
				studentName: 'Siswa Satu',
				nisn: '0001',
				subject: 'Matematika',
				violationType: 'Pindah tab',
				totalViolations: 1,
				kind: 'violation',
				attemptId: 'attempt_1'
			}
		],
		logLimit: 500,
		truncated: true
	});
	assert.doesNotMatch(JSON.stringify(data), /drop-me|device-secret/);
});

test('violations load memakai batas aman saat endpoint gagal', async () => {
	await captureWarnings(async () => {
		for (const result of [
			jsonResponse({ message: 'unauthorized' }, 401),
			jsonResponse({ logs: 'nope' }, 200),
			new Error('offline')
		]) {
			const data = await violationsLoad(fakeEvent(() => result).event);
			assert.deepEqual(data, { logs: [], logLimit: 500, truncated: false });
		}
	});
});

test('violations load mempertahankan kind dan attemptId lama sebagai null', async () => {
	const legacy = {
		id: 'log_legacy',
		createdAt: '2026-11-15T00:00:00.000Z',
		timestamp: '15/11/2026 07.00.00',
		studentName: 'Siswa Lama',
		nisn: '0002',
		subject: 'Informatika',
		violationType: 'Pindah tab',
		totalViolations: 2
	};
	const { event } = fakeEvent(() =>
		jsonResponse({ logs: [legacy], logLimit: 500, truncated: false })
	);

	const data = await violationsLoad(event);

	assert.deepEqual(data.logs, [
		{
			id: 'log_legacy',
			createdAt: '2026-11-15T00:00:00.000Z',
			timestamp: '15/11/2026 07.00.00',
			studentName: 'Siswa Lama',
			nisn: '0002',
			subject: 'Informatika',
			violationType: 'Pindah tab',
			totalViolations: 2,
			kind: null,
			attemptId: null
		}
	]);
});
