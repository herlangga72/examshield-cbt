/**
 * Local, non-network tests for the staging benchmark harness.
 *
 * Run with:
 *   node --test scripts/bench.test.mjs
 *
 * The tests use no remote origin, no credentials, no `.env` file and no form.
 */

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
	ALLOWED_STUDENT_COUNTS,
	WORKLOAD_POLICY,
	assertBenchTarget,
	buildScenario,
	computeCostReport,
	jitteredDelay,
	latencySummary,
	metricsTemplate,
	parseAllowOrigins,
	percentile,
	priceTemplate,
	productionHostReason,
	syntheticIdentities
} from './bench-lib.mjs';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const loadtestPath = path.join(scriptDir, 'bench-loadtest.mjs');
const costPath = path.join(scriptDir, 'bench-cost.mjs');
const node = process.execPath;

/**
 * @param {string[]} args
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {{status:number|null,stdout:string,stderr:string}}
 */
function runCli(args, env = {}) {
	const result = spawnSync(node, args, {
		encoding: 'utf8',
		env: { ...process.env, ...env },
		timeout: 20_000
	});
	return {
		status: result.status,
		stdout: result.stdout ?? '',
		stderr: result.stderr ?? ''
	};
}

/**
 * @param {string[]} args
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {Promise<{status:number|null,stdout:string,stderr:string}>}
 */
function runCliAsync(args, env = {}) {
	return new Promise((resolve, reject) => {
		const child = spawn(node, args, {
			env: { ...process.env, ...env },
			stdio: ['ignore', 'pipe', 'pipe']
		});
		let stdout = '';
		let stderr = '';
		child.stdout.on('data', (chunk) => {
			stdout += chunk;
		});
		child.stderr.on('data', (chunk) => {
			stderr += chunk;
		});
		child.on('error', reject);
		child.on('close', (status) => resolve({ status, stdout, stderr }));
	});
}

/**
 * Minimal local staging API used only to execute the real run loop without
 * network access. It mirrors response shapes, not database behavior.
 */
function createMockStagingServer() {
	const finished = new Set();
	const counts = { unlock: 0, heartbeat: 0, forceEnd: 0, deleteExam: 0, logout: 0 };
	const server = http.createServer(async (request, response) => {
		const url = new URL(request.url ?? '/', 'http://127.0.0.1');
		let raw = '';
		for await (const chunk of request) raw += chunk;
		let body = {};
		try {
			body = raw ? JSON.parse(raw) : {};
		} catch {
			body = {};
		}
		const send = (status, value, headers = {}) => {
			response.writeHead(status, { 'content-type': 'application/json', ...headers });
			response.end(JSON.stringify(value));
		};
		const path = url.pathname;
		if (path === '/health/live' || path === '/health/ready') {
			return send(200, { ok: true });
		}
		if (path === '/api/login') {
			return send(
				200,
				{ ok: true, user: { id: 'teacher', username: 'synthetic', role: 'teacher' } },
				{ 'set-cookie': '__session=mock-session; Path=/; HttpOnly; SameSite=Lax' }
			);
		}
		let match = path.match(/^\/api\/exams\/([^/]+)\/unlock$/);
		if (match) {
			counts.unlock += 1;
			const id = `att_${body.nisn}`;
			return send(200, {
				ok: true,
				resumed: false,
				url: 'http://127.0.0.1:9/never-opened',
				exam: {
					id: match[1],
					subject: 'mock',
					date: '2026-11-15',
					startTime: '00:00',
					endTime: '23:59',
					duration: 90,
					hasForm: true
				},
				attempt: {
					id,
					examId: match[1],
					subject: 'mock',
					studentName: body.studentName,
					nisn: body.nisn,
					status: 'active',
					deadline: Date.now() + 5_400_000,
					remainingSeconds: 5400,
					violations: 0,
					strikes: 0,
					unlockCount: 0,
					extensionCount: 0,
					endedAt: null,
					exitReason: null
				},
				serverNow: Date.now()
			});
		}
		match = path.match(/^\/api\/attempts\/([^/]+)\/heartbeat$/);
		if (match) {
			counts.heartbeat += 1;
			return send(200, {
				ok: true,
				attempt: {
					id: match[1],
					status: finished.has(match[1]) ? 'finished' : 'active',
					deadline: Date.now() + 5_400_000,
					remainingSeconds: 5400,
					violations: 0,
					strikes: 0,
					unlockCount: 0,
					extensionCount: 0,
					endedAt: null,
					exitReason: null
				},
				serverNow: Date.now()
			});
		}
		match = path.match(/^\/api\/attempts\/([^/]+)\/resume$/);
		if (match) {
			return send(200, {
				ok: true,
				resumed: true,
				attempt: { id: match[1], status: 'active' },
				exam: { id: 'exam_mock' },
				url: 'http://127.0.0.1:9/never-opened',
				serverNow: Date.now()
			});
		}
		match = path.match(/^\/api\/attempts\/([^/]+)\/violations$/);
		if (match) return send(200, { ok: true, violations: 1, strikes: 1, shouldLock: false });
		match = path.match(/^\/api\/attempts\/([^/]+)\/extend$/);
		if (match) return send(200, { ok: true, attempt: { id: match[1], status: 'active', extensionCount: 1 } });
		match = path.match(/^\/api\/attempts\/([^/]+)\/force-end$/);
		if (match) {
			counts.forceEnd += 1;
			finished.add(match[1]);
			return send(200, { ok: true, attempt: { id: match[1], status: 'finished' } });
		}
		if (path === '/api/exams' && request.method === 'POST') {
			return send(201, {
				id: 'exam_mock',
				subject: body.subject,
				date: body.date,
				startTime: body.startTime,
				endTime: body.endTime,
				duration: body.duration,
				pin: body.pin,
				url: body.url,
				usesGlobalUrl: false
			});
		}
		if (path === '/api/exams' && request.method === 'GET') return send(200, { exams: [] });
		if (path === '/api/exams/exam_mock' && request.method === 'DELETE') {
			counts.deleteExam += 1;
			return send(200, { ok: true });
		}
		if (path === '/api/teacher/monitoring') return send(200, { attempts: [], serverNow: Date.now() });
		if (path === '/api/attempts') {
			return send(200, {
				attempts: [],
				serverNow: Date.now(),
				mode: url.searchParams.has('since') ? 'delta' : 'full',
				nextSince: new Date().toISOString()
			});
		}
		if (path === '/api/teacher/dashboard') {
			return send(200, { exams: [], activeAttempts: [], stats: {} });
		}
		if (path === '/api/logout') {
			counts.logout += 1;
			return send(200, { ok: true });
		}
		return send(404, { message: `mock missing ${request.method} ${path}` });
	});
	return { server, counts };
}

test('target safety requires an explicit allowlist', () => {
	assert.throws(
		() => assertBenchTarget('http://127.0.0.1:5199', []),
		/explicit --allow-origin/
	);
	assert.throws(
		() => assertBenchTarget('http://127.0.0.1:5199', ['http://127.0.0.1:5200']),
		/not in the explicit allowlist/
	);
});

test('target safety accepts explicit loopback and staging origins only', () => {
	const loopback = assertBenchTarget('http://127.0.0.1:5199', ['http://127.0.0.1:5199']);
	assert.equal(loopback.loopback, true);
	assert.equal(loopback.origin, 'http://127.0.0.1:5199');

	const staging = assertBenchTarget('https://examshield-staging.example.test', [
		'https://examshield-staging.example.test'
	]);
	assert.equal(staging.loopback, false);
	assert.equal(staging.stagingLike, true);

	assert.throws(
		() => assertBenchTarget('http://staging.example.test', ['http://staging.example.test']),
		/must use https/
	);
	assert.throws(
		() =>
			assertBenchTarget('https://examshield-cbt-2026.web.app', [
				'https://examshield-cbt-2026.web.app'
			]),
		/refusing production target/
	);
	assert.throws(
		() => assertBenchTarget('https://prod-api.example.test', ['https://prod-api.example.test']),
		/production/
	);
});

test('target safety rejects credentials, paths, queries and fragments', () => {
	for (const target of [
		'https://user:pass@staging.example.test',
		'https://staging.example.test/api',
		'https://staging.example.test/?a=1',
		'https://staging.example.test/#fragment'
	]) {
		assert.throws(() => assertBenchTarget(target, [target]));
	}
});

test('allowlist normalization deduplicates exact origins', () => {
	assert.deepEqual(
		parseAllowOrigins('https://staging.example.test/, https://staging.example.test'),
		['https://staging.example.test']
	);
});

test('production host detection is narrow and explicit', () => {
	assert.match(productionHostReason('examshield-cbt-2026.web.app') ?? '', /production identifier/);
	assert.match(productionHostReason('prod-api.example.test') ?? '', /production/);
	assert.equal(productionHostReason('staging.example.test'), null);
	assert.equal(productionHostReason('contest.example.test'), null);
});

test('synthetic identities are deterministic and contain no real data', () => {
	const first = syntheticIdentities(150, 12345);
	const second = syntheticIdentities(150, 12345);
	assert.deepEqual(first, second);
	assert.equal(first.length, 150);
	assert.equal(new Set(first.map((student) => student.nisn)).size, 150);
	assert.equal(new Set(first.map((student) => student.clientId)).size, 150);
	for (const student of first) {
		assert.match(student.name, /^Siswa Uji \d{3}$/);
		assert.match(student.nisn, /^SYN-\d{3}$/);
		assert.match(student.clientId, /^bench-12345-\d{3}$/);
		assert.ok(student.clientId.length >= 8);
	}
});

test('20/150 workload is deterministic for a seed and uses correct jitter', () => {
	const twenty = buildScenario({ students: 20, seed: 12345 });
	const again = buildScenario({ students: 20, seed: 12345 });
	const hundredFifty = buildScenario({ students: 150, seed: 12345 });

	assert.equal(twenty.students.length, 20);
	assert.equal(hundredFifty.students.length, 150);
	assert.equal(twenty.fingerprint, again.fingerprint);
	assert.notEqual(twenty.fingerprint, hundredFifty.fingerprint);
	const largeById = new Map(hundredFifty.students.map((student) => [student.index, student]));
	assert.deepEqual(
		twenty.students.map((student) => [student.index, student.startOffsetMs]),
		twenty.students.map((student) => [student.index, largeById.get(student.index)?.startOffsetMs])
	);
	for (const student of hundredFifty.students) {
		assert.ok(student.startOffsetMs >= 0);
		assert.ok(student.startOffsetMs <= WORKLOAD_POLICY.startWindowSeconds * 1000);
	}
	assert.equal(twenty.workflow.reconnectOfflineMs, 20_000);
	assert.deepEqual(
		[0, 0.5, 0.999999].map((random) => jitteredDelay(8000, random)),
		[6400, 8000, 9600]
	);
	assert.deepEqual(
		[0, 0.5, 0.999999].map((random) => jitteredDelay(30_000, random)),
		[24_000, 30_000, 36_000]
	);
});

test('approved workload rates stay inside the documented planning range', () => {
	const twenty = buildScenario({ students: 20, seed: 12345 });
	const hundredFifty = buildScenario({ students: 150, seed: 12345 });

	assert.ok(twenty.expected.measureRequestsPerSecond >= 2.0);
	assert.ok(twenty.expected.measureRequestsPerSecond <= 3.5);
	assert.ok(hundredFifty.expected.measureRequestsPerSecond >= 15.6);
	assert.ok(hundredFifty.expected.measureRequestsPerSecond <= 23.4);
	assert.equal(hundredFifty.expected.byRoute.unlock.start, 150);
	assert.equal(twenty.expected.byRoute.violation.measure, 1);
	assert.equal(twenty.expected.byRoute.extension.measure, 1);
	assert.equal(twenty.expected.byRoute['force-end'].measure, 1);
	assert.equal(twenty.expected.byRoute.resume.measure, 1);
});

test('unapproved student counts are rejected', () => {
	assert.deepEqual(ALLOWED_STUDENT_COUNTS, [20, 150]);
	assert.throws(() => buildScenario({ students: 80 }), /one of 20, 150/);
	assert.throws(() => buildScenario({ students: 0 }), /one of 20, 150/);
});

test('latency summaries do not fabricate values for empty samples', () => {
	assert.deepEqual(latencySummary([]), {
		count: 0,
		min: null,
		mean: null,
		p50: null,
		p95: null,
		p99: null,
		max: null,
		unit: 'ms'
	});
	assert.equal(percentile([1, 2, 3, 4], 0.5), 2.5);
	assert.equal(percentile([1, 2, 3, 4], 0.95), 3.8499999999999996);
	const summary = latencySummary([10, 20, 30, 40]);
	assert.equal(summary.count, 4);
	assert.equal(summary.min, 10);
	assert.equal(summary.max, 40);
	assert.equal(summary.mean, 25);
	assert.equal(summary.p50, 25);
});

const knownBaselineMetrics = {
	provider: 'firestore',
	label: 'baseline',
	students: 20,
	measuredDurationSeconds: 900,
	workloadFingerprint: 'same-workload',
	cloudRun: { vcpuSeconds: 100, gibSeconds: 200, requests: 1000, egressGiB: 1 },
	database: { reads: 10, writes: 5, deletes: 1, storageGiBMonths: 2, egressGiB: 1 }
};

const knownCandidateMetrics = {
	provider: 'turso',
	label: 'candidate',
	students: 20,
	measuredDurationSeconds: 900,
	workloadFingerprint: 'same-workload',
	cloudRun: { vcpuSeconds: 100, gibSeconds: 200, requests: 1000, egressGiB: 1 },
	database: { rowsRead: 10, rowsWritten: 5, storageGiBMonths: 2, egressGiB: 1 }
};

const knownPrices = {
	currency: 'USD',
	source: 'test-only prices, not provider rates',
	cloudRun: {
		vcpuSecondUsd: 0.00001,
		gibSecondUsd: 0.000002,
		requestUsd: 0.0000004,
		egressGiB: 0.12
	},
	firestore: {
		documentReadUsd: 0.0000003,
		documentWriteUsd: 0.0000018,
		documentDeleteUsd: 0.00000002,
		storageGiBMonthUsd: 0.18,
		egressGiB: 0.12
	},
	turso: {
		rowsReadUsd: 0.0000004,
		rowsWrittenUsd: 0.000002,
		storageGiBMonthUsd: 0.2,
		egressGiB: 0.12
	}
};

test('cost formulas are explicit and do not apply free-tier credits', () => {
	const report = computeCostReport({
		baseline: knownBaselineMetrics,
		candidate: knownCandidateMetrics,
		prices: knownPrices
	});
	assert.equal(report.comparable, true);
	const expectedCloudRun =
		100 * 0.00001 + 200 * 0.000002 + 1000 * 0.0000004 + 1 * 0.12;
	const expectedBaseline =
		expectedCloudRun +
		10 * 0.0000003 +
		5 * 0.0000018 +
		1 * 0.00000002 +
		2 * 0.18 +
		1 * 0.12;
	const expectedCandidate =
		expectedCloudRun +
		10 * 0.0000004 +
		5 * 0.000002 +
		2 * 0.2 +
		1 * 0.12;
	assert.ok(Math.abs(report.baseline.totalCost - expectedBaseline) < 1e-9);
	assert.ok(Math.abs(report.candidate.totalCost - expectedCandidate) < 1e-9);
	assert.equal(report.baseline.status, 'computed');
	assert.equal(report.candidate.status, 'computed');
	assert.ok(report.baseline.perStudentHour > 0);
	assert.ok(report.difference);
	assert.ok(
		Math.abs(
			report.difference.candidateMinusBaseline -
				(expectedCandidate - expectedBaseline)
		) < 1e-9
	);
});

test('missing prices yield not_computable rather than invented numbers', () => {
	const baseline = metricsTemplate('firestore', 'baseline', knownBaselineMetrics);
	const candidate = metricsTemplate('turso', 'candidate', knownCandidateMetrics);
	const prices = priceTemplate();
	const report = computeCostReport({ baseline, candidate, prices });
	assert.equal(report.baseline.status, 'not_computable');
	assert.equal(report.candidate.status, 'not_computable');
	assert.equal(report.baseline.totalCost, null);
	assert.ok(report.baseline.missingInputs.includes('prices.cloudRun.vcpuSecondUsd'));
	assert.ok(report.candidate.missingInputs.includes('prices.turso.rowsReadUsd'));
});

test('mismatched workloads are marked not comparable', () => {
	const report = computeCostReport({
		baseline: knownBaselineMetrics,
		candidate: { ...knownCandidateMetrics, workloadFingerprint: 'different-workload' },
		prices: knownPrices
	});
	assert.equal(report.comparable, false);
	assert.equal(report.difference, null);
	assert.match(report.comparisonNotes.join(' '), /not comparable/);
});

test('zero observed usage with a verified zero price is computable', () => {
	const baseline = {
		...knownBaselineMetrics,
		cloudRun: { vcpuSeconds: 0, gibSeconds: 0, requests: 0, egressGiB: 0 },
		database: { reads: 0, writes: 0, deletes: 0, storageGiBMonths: 0, egressGiB: 0 }
	};
	const candidate = {
		...knownCandidateMetrics,
		cloudRun: { vcpuSeconds: 0, gibSeconds: 0, requests: 0, egressGiB: 0 },
		database: { rowsRead: 0, rowsWritten: 0, storageGiBMonths: 0, egressGiB: 0 }
	};
	const zeroPrices = {
		...knownPrices,
		cloudRun: {
			vcpuSecondUsd: 0,
			gibSecondUsd: 0,
			requestUsd: 0,
			egressGiB: 0
		},
		firestore: {
			documentReadUsd: 0,
			documentWriteUsd: 0,
			documentDeleteUsd: 0,
			storageGiBMonthUsd: 0,
			egressGiB: 0
		},
		turso: {
			rowsReadUsd: 0,
			rowsWrittenUsd: 0,
			storageGiBMonthUsd: 0,
			egressGiB: 0
		}
	};
	const report = computeCostReport({ baseline, candidate, prices: zeroPrices });
	assert.equal(report.baseline.status, 'computed');
	assert.equal(report.baseline.totalCost, 0);
});

test('dry-run sends no request and does not read credentials', () => {
	const result = runCli(
		[
			loadtestPath,
			'--base-url',
			'http://127.0.0.1:1',
			'--allow-origin',
			'http://127.0.0.1:1',
			'--students',
			'20',
			'--duration-seconds',
			'30',
			'--dry-run'
		],
		{
			BENCH_TEACHER_USERNAME: 'sentinel-user',
			BENCH_TEACHER_PASSWORD: 'sentinel-password'
		}
	);
	assert.equal(result.status, 0, result.stderr);
	const report = JSON.parse(result.stdout);
	assert.equal(report.status, 'dry-run');
	assert.equal(report.noRequestSent, true);
	assert.equal(report.credentialsRead, false);
	assert.equal(report.workload.students, 20);
	assert.equal(report.workload.exploratoryOnly, true);
	assert.ok(!result.stdout.includes('sentinel-password'));
	assert.ok(!result.stdout.includes('sentinel-user'));
});

test('production target is refused before dry-run output', () => {
	const result = runCli([
		loadtestPath,
		'--base-url',
		'https://examshield-cbt-2026.web.app',
		'--allow-origin',
		'https://examshield-cbt-2026.web.app',
		'--students',
		'20',
		'--dry-run'
	]);
	assert.equal(result.status, 2);
	assert.equal(result.stdout, '');
	const error = JSON.parse(result.stderr);
	assert.equal(error.ok, false);
	assert.match(error.error, /refusing production target/);
});

test('missing allowlist and unapproved student counts are refused', () => {
	const missingAllowlist = runCli([
		loadtestPath,
		'--base-url',
		'http://127.0.0.1:5199',
		'--students',
		'20',
		'--dry-run'
	]);
	assert.equal(missingAllowlist.status, 2);
	assert.match(JSON.parse(missingAllowlist.stderr).error, /explicit --allow-origin/);

	const unapproved = runCli([
		loadtestPath,
		'--base-url',
		'http://127.0.0.1:5199',
		'--allow-origin',
		'http://127.0.0.1:5199',
		'--students',
		'80',
		'--dry-run'
	]);
	assert.equal(unapproved.status, 2);
	assert.match(JSON.parse(unapproved.stderr).error, /one of 20, 150/);
});

test('credentials are not accepted as command-line arguments', () => {
	const result = runCli([
		loadtestPath,
		'--base-url',
		'http://127.0.0.1:5199',
		'--allow-origin',
		'http://127.0.0.1:5199',
		'--students',
		'20',
		'--teacher-password',
		'sentinel',
		'--dry-run'
	]);
	assert.equal(result.status, 2);
	assert.match(JSON.parse(result.stderr).error, /unknown option/);
});

test('cost CLI computes with complete inputs and refuses incomplete prices', () => {
	const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'examshield-bench-'));
	const baselinePath = path.join(directory, 'baseline.json');
	const candidatePath = path.join(directory, 'candidate.json');
	const pricesPath = path.join(directory, 'prices.json');
	const incompletePath = path.join(directory, 'incomplete.json');
	fs.writeFileSync(baselinePath, JSON.stringify(knownBaselineMetrics));
	fs.writeFileSync(candidatePath, JSON.stringify(knownCandidateMetrics));
	fs.writeFileSync(pricesPath, JSON.stringify(knownPrices));
	fs.writeFileSync(incompletePath, JSON.stringify(priceTemplate()));

	const complete = runCli([
		costPath,
		'--baseline',
		baselinePath,
		'--candidate',
		candidatePath,
		'--prices',
		pricesPath
	]);
	assert.equal(complete.status, 0, complete.stderr);
	const report = JSON.parse(complete.stdout);
	assert.equal(report.baseline.status, 'computed');
	assert.equal(report.candidate.status, 'computed');
	assert.equal(report.comparable, true);

	const incomplete = runCli([
		costPath,
		'--baseline',
		baselinePath,
		'--candidate',
		candidatePath,
		'--prices',
		incompletePath
	]);
	assert.equal(incomplete.status, 2);
	const incompleteReport = JSON.parse(incomplete.stdout);
	assert.equal(incompleteReport.baseline.status, 'not_computable');
	assert.ok(incompleteReport.baseline.missingInputs.length > 0);
});

test('real mode runs, reports assertion gaps and cleans up against a local mock', async () => {
	const mock = createMockStagingServer();
	await new Promise((resolve) => mock.server.listen(0, '127.0.0.1', resolve));
	const address = mock.server.address();
	assert.ok(address && typeof address === 'object');
	const origin = `http://127.0.0.1:${address.port}`;
	try {
		const result = await runCliAsync(
			[
				loadtestPath,
				'--base-url',
				origin,
				'--allow-origin',
				origin,
				'--students',
				'20',
				'--start-window-seconds',
				'0',
				'--warmup-seconds',
				'0',
				'--duration-seconds',
				'1',
				'--timeout-ms',
				'2000',
				'--max-in-flight',
				'32'
			],
			{
				BENCH_TEACHER_USERNAME: 'synthetic',
				BENCH_TEACHER_PASSWORD: 'test-only-sentinel'
			}
		);
		assert.equal(result.status, 1, result.stderr);
		const report = JSON.parse(result.stdout);
		assert.equal(report.status, 'failed');
		assert.equal(report.observed.attemptsCreated, 20);
		assert.equal(report.observed.unexpectedServerErrors, 0);
		assert.equal(report.correctness.assertions.allStudentsUnlocked, true);
		assert.equal(report.correctness.assertions.teacherLogin, true);
		assert.equal(report.correctness.assertions.examReady, true);
		assert.equal(report.correctness.pass, false);
		assert.ok(report.correctness.assertionGaps.includes('allStudentsHeartbeat'));
		assert.ok(report.correctness.assertionGaps.includes('reconnectObserved'));
		assert.equal(report.cleanup.attempted, true);
		assert.ok(report.cleanup.forceEndedAttempts >= 1);
		assert.equal(report.cleanup.deletedExam, true);
		assert.equal(report.cleanup.loggedOut, true);
		assert.ok(!result.stdout.includes('test-only-sentinel'));
		assert.ok(!result.stdout.includes('mock-session'));
		assert.equal(mock.counts.unlock, 20);
		assert.equal(mock.counts.deleteExam, 1);
		assert.equal(mock.counts.logout, 1);
	} finally {
		await new Promise((resolve) => mock.server.close(resolve));
	}
});
