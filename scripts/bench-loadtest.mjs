#!/usr/bin/env node
/**
 * Staging benchmark harness for the approved 20/150 synthetic student workload.
 *
 * Safety properties:
 * - performs no I/O in --dry-run;
 * - requires an explicit --allow-origin (or BENCH_ALLOWED_ORIGINS) that exactly
 *   matches the base origin;
 * - refuses documented production identifiers and production-looking host labels;
 * - rejects credentials, paths, queries and fragments in the base URL;
 * - follows no redirects, so a staging URL cannot redirect traffic elsewhere;
 * - sends only synthetic names, IDs and reasons;
 * - never opens or submits a Google Form, and never reads `.env`;
 * - reads teacher credentials only from named environment variables or a
 *   permission-restricted JSON file, and never prints them.
 *
 * This harness does not deploy, mutate production, bypass rate limits, or claim
 * a measured result without an actual run. Provider CPU, memory, database
 * operation, egress and billing counters must be collected externally and
 * supplied to bench-cost.mjs.
 */

import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

import {
	ALLOWED_STUDENT_COUNTS,
	BENCH_VERSION,
	SEED_DEFAULT,
	WORKLOAD_POLICY,
	assertBenchTarget,
	buildScenario,
	jitteredDelay,
	latencySummary,
	metricsTemplate,
	phaseForElapsed,
	priceTemplate,
	roundOrNull,
	streamRandom
} from './bench-lib.mjs';

const EXIT_OK = 0;
const EXIT_FAILED = 1;
const EXIT_USAGE = 2;
const EXIT_INTERRUPTED = 130;

const DEFAULT_TIMEOUT_MS = 10_000;
const DEFAULT_MAX_IN_FLIGHT = 64;
const SYNTHETIC_FORM_URL = 'http://127.0.0.1:9/bench-form-never-opened';

const HELP = `ExamShield staging benchmark harness (${BENCH_VERSION})

Usage:
  node scripts/bench-loadtest.mjs --base-url <origin> --allow-origin <origin> \\
    --students <20|150> [options]

Required:
  --base-url <origin>         Target origin, for example http://127.0.0.1:5199
  --allow-origin <origin>     Explicit allowlist entry; repeat or comma-separate.
                              Also accepted through BENCH_ALLOWED_ORIGINS.
  --students <20|150>         Approved synthetic student count.

Run options:
  --seed <integer>            Deterministic seed (default ${SEED_DEFAULT}).
  --start-window-seconds <n>  Randomized unlock window (default 120).
  --warmup-seconds <n>        Warm-up before the measured window (default 60).
  --duration-seconds <n>      Measured steady-state window (default 900).
  --exam-id <id>              Use an existing synthetic staging exam. If omitted,
                              a synthetic exam is created and deleted during cleanup.
  --max-in-flight <n>         Maximum concurrent HTTP requests (default ${DEFAULT_MAX_IN_FLIGHT}).
  --timeout-ms <n>            Per-request timeout (default ${DEFAULT_TIMEOUT_MS}).
  --max-retries <n>           Retries for network errors and 5xx only (default 0).
  --cold-start                Record an explicit first-request health probe.
  --keep-resources            Keep the created exam and active attempts for inspection.
  --json-out <file>           Write the JSON report to a file.

Credentials:
  Teacher username and password are read from BENCH_TEACHER_USERNAME and
  BENCH_TEACHER_PASSWORD, or from --credentials-file <path>, a JSON file with
  { "username": "...", "password": "..." } that is not group/world readable.
  Values are never accepted as command-line arguments and never printed.

Modes:
  --dry-run                   Validate the target and print the deterministic
                              workload plan. Sends no request and reads no credentials.
  --help                      Print this help.

Exit codes:
  0 completed or valid dry-run
  1 benchmark or correctness failure
  2 usage or target-safety refusal
  130 interrupted after cleanup
`;

/**
 * @param {string[]} argv
 * @returns {Record<string, string|boolean|string[]>}
 */
function parseArgs(argv) {
	const values = {};
	const valueFlags = new Set([
		'--base-url',
		'--allow-origin',
		'--students',
		'--seed',
		'--start-window-seconds',
		'--warmup-seconds',
		'--duration-seconds',
		'--exam-id',
		'--max-in-flight',
		'--timeout-ms',
		'--max-retries',
		'--json-out',
		'--credentials-file',
		'--teacher-username-env',
		'--teacher-password-env'
	]);
	const booleanFlags = new Set([
		'--dry-run',
		'--cold-start',
		'--keep-resources',
		'--help'
	]);

	for (let index = 0; index < argv.length; index += 1) {
		const token = argv[index];
		if (token === '--') {
			throw new Error('unexpected positional arguments: benchmark options only');
		}
		const equals = token.indexOf('=');
		const flag = equals === -1 ? token : token.slice(0, equals);
		const inline = equals === -1 ? null : token.slice(equals + 1);

		if (booleanFlags.has(flag)) {
			if (inline !== null) throw new Error(`${flag} does not take a value`);
			values[flag] = true;
			continue;
		}
		if (!valueFlags.has(flag)) {
			throw new Error(`unknown option: ${token}`);
		}
		let value = inline;
		if (value === null) {
			index += 1;
			value = argv[index];
		}
		if (value === undefined || value === '' || value.startsWith('--')) {
			throw new Error(`${flag} requires a value`);
		}
		if (flag === '--allow-origin') {
			const existing = Array.isArray(values[flag]) ? values[flag] : [];
			values[flag] = [...existing, value];
		} else {
			values[flag] = value;
		}
	}
	return values;
}

/**
 * @param {unknown} value
 * @param {string} name
 * @param {number} fallback
 * @param {{min?:number,max?:number}} [bounds]
 * @returns {number}
 */
function parseInteger(value, name, fallback, bounds = {}) {
	if (value === undefined || value === null || value === '') return fallback;
	const number = Number(value);
	if (!Number.isInteger(number)) throw new Error(`${name} must be an integer`);
	if (bounds.min !== undefined && number < bounds.min) {
		throw new Error(`${name} must be at least ${bounds.min}`);
	}
	if (bounds.max !== undefined && number > bounds.max) {
		throw new Error(`${name} must be at most ${bounds.max}`);
	}
	return number;
}

/**
 * @param {string[]} values
 * @returns {string[]}
 */
function flattenOrigins(values) {
	return values.flatMap((value) => String(value).split(',')).map((value) => value.trim()).filter(Boolean);
}

/**
 * @param {Record<string, string|boolean|string[]>} args
 * @returns {{
 *   baseUrl: string,
 *   allowOrigins: string[],
 *   students: number,
 *   seed: number,
 *   startWindowSeconds: number,
 *   warmupSeconds: number,
 *   durationSeconds: number,
 *   examId: string|null,
 *   maxInFlight: number,
 *   timeoutMs: number,
 *   maxRetries: number,
 *   dryRun: boolean,
 *   coldStart: boolean,
 *   keepResources: boolean,
 *   jsonOut: string|null,
 *   credentialsFile: string|null,
 *   teacherUsernameEnv: string,
 *   teacherPasswordEnv: string
 * }}
 */
function normalizeOptions(args) {
	const baseUrl = String(args['--base-url'] ?? process.env.BENCH_BASE_URL ?? '').trim();
	if (!baseUrl) throw new Error('--base-url is required');

	const cliOrigins = Array.isArray(args['--allow-origin']) ? args['--allow-origin'] : [];
	const envOrigins = process.env.BENCH_ALLOWED_ORIGINS ? [process.env.BENCH_ALLOWED_ORIGINS] : [];
	const allowOrigins = flattenOrigins([...cliOrigins, ...envOrigins]);

	const students = parseInteger(
		args['--students'] ?? process.env.BENCH_STUDENTS,
		'--students',
		NaN,
		{ min: 1, max: 150 }
	);
	if (!Number.isInteger(students) || Number.isNaN(students)) {
		throw new Error(`--students is required and must be one of ${ALLOWED_STUDENT_COUNTS.join(', ')}`);
	}

	return {
		baseUrl,
		allowOrigins,
		students,
		seed: parseInteger(args['--seed'] ?? process.env.BENCH_SEED, '--seed', SEED_DEFAULT, {
			min: 0
		}),
		startWindowSeconds: parseInteger(
			args['--start-window-seconds'],
			'--start-window-seconds',
			WORKLOAD_POLICY.startWindowSeconds,
			{ min: 0, max: 3_600 }
		),
		warmupSeconds: parseInteger(args['--warmup-seconds'], '--warmup-seconds', WORKLOAD_POLICY.warmupSeconds, {
			min: 0,
			max: 3_600
		}),
		durationSeconds: parseInteger(
			args['--duration-seconds'],
			'--duration-seconds',
			WORKLOAD_POLICY.measurementSeconds,
			{ min: 1, max: 7_200 }
		),
		examId: args['--exam-id'] ? String(args['--exam-id']).trim() : null,
		maxInFlight: parseInteger(args['--max-in-flight'], '--max-in-flight', DEFAULT_MAX_IN_FLIGHT, {
			min: 1,
			max: 512
		}),
		timeoutMs: parseInteger(args['--timeout-ms'], '--timeout-ms', DEFAULT_TIMEOUT_MS, {
			min: 500,
			max: 120_000
		}),
		maxRetries: parseInteger(args['--max-retries'], '--max-retries', 0, { min: 0, max: 5 }),
		dryRun: args['--dry-run'] === true,
		coldStart: args['--cold-start'] === true,
		keepResources: args['--keep-resources'] === true,
		jsonOut: args['--json-out'] ? path.resolve(String(args['--json-out'])) : null,
		credentialsFile: args['--credentials-file'] ? path.resolve(String(args['--credentials-file'])) : null,
		teacherUsernameEnv: String(args['--teacher-username-env'] ?? 'BENCH_TEACHER_USERNAME'),
		teacherPasswordEnv: String(args['--teacher-password-env'] ?? 'BENCH_TEACHER_PASSWORD')
	};
}

/**
 * @param {{
 *   startWindowSeconds:number,
 *   warmupSeconds:number,
 *   durationSeconds:number,
 *   students:number,
 *   seed:number
 * }} options
 * @returns {object}
 */
function scenarioSummary(options) {
	const scenario = buildScenario({
		students: options.students,
		seed: options.seed,
		startWindowSeconds: options.startWindowSeconds,
		warmupSeconds: options.warmupSeconds,
		durationSeconds: options.durationSeconds
	});
	const approved =
		options.startWindowSeconds === WORKLOAD_POLICY.startWindowSeconds &&
		options.warmupSeconds === WORKLOAD_POLICY.warmupSeconds &&
		options.durationSeconds === WORKLOAD_POLICY.measurementSeconds;
	return {
		version: scenario.version,
		approvedWorkload: approved,
		exploratoryOnly: !approved,
		seed: scenario.seed,
		students: scenario.students.length,
		identityPool: scenario.identifierPoolSize,
		identityScheme: 'Siswa Uji NNN / SYN-NNN / bench-<seed>-NNN',
		studentSample: scenario.students.slice(0, 5).map((student) => ({
			name: student.name,
			nisn: student.nisn,
			clientId: student.clientId,
			startOffsetMs: student.startOffsetMs
		})),
		startOffsetsMs: scenario.students.map((student) => student.startOffsetMs),
		timeline: {
			startWindowSeconds: options.startWindowSeconds,
			warmupSeconds: options.warmupSeconds,
			measurementSeconds: options.durationSeconds,
			totalSeconds: scenario.totalMs / 1000
		},
		policies: {
			studentHeartbeatMs: WORKLOAD_POLICY.studentHeartbeatMs,
			studentJitter: '+/-20%',
			teacherPollMs: WORKLOAD_POLICY.teacherPollMs,
			teacherJitter: '+/-20%',
			teacherViews: WORKLOAD_POLICY.teacherViews,
			reconnectOfflineSeconds: WORKLOAD_POLICY.reconnectOfflineSeconds,
			reconnectStudentIndex: scenario.workflow.reconnectStudentIndex,
			violationStudentIndex: scenario.workflow.violationStudentIndex,
			extensionStudentIndex: scenario.workflow.extensionStudentIndex,
			forceEndStudentIndex: scenario.workflow.forceEndStudentIndex
		},
		expected: scenario.expected,
		workloadFingerprint: scenario.fingerprint,
		scenario
	};
}

/**
 * @param {object} scenario
 * @returns {object}
 */
function publicScenario(scenarioSummaryValue) {
	const { scenario, ...rest } = scenarioSummaryValue;
	return {
		...rest,
		startOffsetsMs: [...rest.startOffsetsMs],
		expected: {
			...rest.expected,
			byRoute: Object.fromEntries(
				Object.entries(rest.expected.byRoute).map(([route, phases]) => [route, { ...phases }])
			),
			phases: { ...rest.expected.phases }
		}
	};
}

/**
 * @param {number} max
 * @returns {(fn: () => Promise<any>) => Promise<any>}
 */
function createLimiter(max) {
	let active = 0;
	const queue = [];
	const drain = () => {
		if (active >= max || queue.length === 0) return;
		active += 1;
		const { fn, resolve, reject } = queue.shift();
		Promise.resolve()
			.then(fn)
			.then(resolve, reject)
			.finally(() => {
				active -= 1;
				drain();
			});
	};
	return function run(fn) {
		return new Promise((resolve, reject) => {
			queue.push({ fn, resolve, reject });
			drain();
		});
	};
}

/**
 * @param {number} milliseconds
 * @param {() => boolean} isStopped
 * @returns {Promise<void>}
 */
async function sleep(milliseconds, isStopped) {
	let remaining = Math.max(0, milliseconds);
	while (remaining > 0) {
		if (isStopped()) return;
		const chunk = Math.min(remaining, 100);
		await new Promise((resolve) => setTimeout(resolve, chunk));
		remaining -= chunk;
	}
}

/**
 * @param {number} targetEpochMs
 * @param {() => boolean} isStopped
 */
async function sleepUntil(targetEpochMs, isStopped) {
	await sleep(targetEpochMs - Date.now(), isStopped);
}

class MetricsRecorder {
	constructor() {
		/** @type {Array<object>} */
		this.records = [];
	}

	/**
	 * @param {{
	 *   route:string,
	 *   phase:string,
	 *   durationMs:number|null,
	 *   status:number|null,
	 *   ok:boolean,
	 *   timeout:boolean,
	 *   retryCount:number,
	 *   errorClass:string|null
	 * }} record
	 */
	record(record) {
		this.records.push(record);
	}

	/**
	 * @param {string} [phase]
	 * @returns {object}
	 */
	summary(phase) {
		const records = phase ? this.records.filter((record) => record.phase === phase) : this.records;
		const routes = {};
		for (const record of records) {
			const entry = routes[record.route] ?? {
				count: 0,
				success: 0,
				failures: 0,
				timeouts: 0,
				retries: 0,
				statusCodes: {},
				latencyMs: null,
				samples: []
			};
			entry.count += 1;
			if (record.ok) entry.success += 1;
			else entry.failures += 1;
			if (record.timeout) entry.timeouts += 1;
			entry.retries += record.retryCount;
			const statusKey = record.status === null ? 'none' : String(record.status);
			entry.statusCodes[statusKey] = (entry.statusCodes[statusKey] ?? 0) + 1;
			if (typeof record.durationMs === 'number') entry.samples.push(record.durationMs);
			routes[record.route] = entry;
		}
		for (const entry of Object.values(routes)) {
			entry.latencyMs = latencySummary(entry.samples);
			delete entry.samples;
		}
		return {
			phase: phase ?? 'all',
			requestCount: records.length,
			failures: records.filter((record) => !record.ok).length,
			timeouts: records.filter((record) => record.timeout).length,
			statusCodes: records.reduce((counts, record) => {
				const key = record.status === null ? 'none' : String(record.status);
				counts[key] = (counts[key] ?? 0) + 1;
				return counts;
			}, {}),
			routes
		};
	}
}

class BenchHttp {
	/**
	 * @param {{
	 *   origin:string,
	 *   timeoutMs:number,
	 *   maxRetries:number,
	 *   limiter:(fn:() => Promise<any>) => Promise<any>,
	 *   recorder:MetricsRecorder,
	 *   startEpochMs:number,
	 *   scenario:object,
	 *   isStopped:() => boolean
	 * }} options
	 */
	constructor(options) {
		this.origin = options.origin;
		this.timeoutMs = options.timeoutMs;
		this.maxRetries = options.maxRetries;
		this.limiter = options.limiter;
		this.recorder = options.recorder;
		this.startEpochMs = options.startEpochMs;
		this.scenario = options.scenario;
		this.isStopped = options.isStopped;
	}

	/**
	 * @param {{
	 *   method?:string,
	 *   path:string,
	 *   body?:object|null,
	 *   session?:string|null,
	 *   route:string,
	 *   phase?:string
	 * }} request
	 * @returns {Promise<{
	 *   status:number|null,
	 *   ok:boolean,
	 *   body:any,
	 *   durationMs:number|null,
	 *   timeout:boolean,
	 *   retryCount:number,
	 *   errorClass:string|null,
	 *   setCookieHeaders:string[]
	 * }>}
	 */
	async request(request) {
		const startedAt = Date.now();
		const phase =
			request.phase ?? phaseForElapsed(startedAt - this.startEpochMs, this.scenario);
		let retryCount = 0;
		let last = null;

		while (retryCount <= this.maxRetries) {
			if (this.isStopped()) break;
			last = await this.limiter(() => this.perform(request));
			if (last.ok || last.timeout === false && last.status !== null && last.status < 500) break;
			if (retryCount >= this.maxRetries) break;
			retryCount += 1;
			await sleep(250 * retryCount, this.isStopped);
		}

		const result = last ?? {
			status: null,
			ok: false,
			body: null,
			durationMs: null,
			timeout: false,
			errorClass: 'aborted',
			setCookieHeaders: []
		};
		this.recorder.record({
			route: request.route,
			phase,
			durationMs: result.durationMs,
			status: result.status,
			ok: result.ok,
			timeout: result.timeout,
			retryCount,
			errorClass: result.errorClass
		});
		return { ...result, retryCount };
	}

	/**
	 * @param {{
	 *   method?:string,
	 *   path:string,
	 *   body?:object|null,
	 *   session?:string|null
	 * }} request
	 */
	async perform(request) {
		const method = (request.method ?? 'GET').toUpperCase();
		const url = new URL(request.path, this.origin);
		if (url.origin !== this.origin) {
			throw new Error('request escaped the allowlisted origin');
		}
		const headers = {
			accept: 'application/json',
			origin: this.origin,
			'sec-fetch-site': 'same-origin'
		};
		if (request.body !== undefined && request.body !== null) {
			headers['content-type'] = 'application/json';
		}
		if (request.session) headers.cookie = `__session=${request.session}`;

		const start = performance.now();
		try {
			const response = await fetch(url, {
				method,
				headers,
				body: request.body === undefined || request.body === null ? undefined : JSON.stringify(request.body),
				redirect: 'error',
				signal: AbortSignal.timeout(this.timeoutMs)
			});
			const durationMs = performance.now() - start;
			const text = await response.text();
			const setCookieHeaders =
				typeof response.headers.getSetCookie === 'function'
					? response.headers.getSetCookie()
					: [response.headers.get('set-cookie')].filter(Boolean);
			let body = null;
			if (text) {
				try {
					body = JSON.parse(text);
				} catch {
					body = null;
				}
			}
			return {
				status: response.status,
				ok: response.status >= 200 && response.status < 300,
				body,
				durationMs,
				timeout: false,
				errorClass: response.status >= 500 ? `http-${response.status}` : null,
				setCookieHeaders
			};
		} catch (error) {
			const durationMs = performance.now() - start;
			const timeout = error?.name === 'TimeoutError' || error?.name === 'AbortError';
			return {
				status: null,
				ok: false,
				body: null,
				durationMs,
				timeout,
				errorClass: timeout ? 'timeout' : 'network',
				setCookieHeaders: []
			};
		}
	}
}

/**
 * @param {string[]} setCookieHeaders
 * @returns {string|null}
 */
function extractSessionCookie(setCookieHeaders) {
	for (const header of setCookieHeaders) {
		if (typeof header !== 'string') continue;
		const first = header.split(';')[0]?.trim();
		if (first?.startsWith('__session=')) {
			const value = first.slice('__session='.length);
			return value || null;
		}
	}
	return null;
}

/**
 * @param {fs.Stats} stats
 * @param {string} filePath
 */
function assertPrivateCredentialFile(stats, filePath) {
	if (!stats.isFile()) throw new Error('credentials file must be a regular file');
	if (process.platform !== 'win32' && (stats.mode & 0o077) !== 0) {
		throw new Error(
			`credentials file ${filePath} is group/world accessible; chmod 600 it or use environment variables`
		);
	}
}

/**
 * @param {ReturnType<typeof normalizeOptions>} options
 * @returns {{username:string,password:string,source:string}}
 */
function loadTeacherCredentials(options) {
	if (options.credentialsFile) {
		const stats = fs.statSync(options.credentialsFile);
		assertPrivateCredentialFile(stats, options.credentialsFile);
		/** @type {{username?:unknown,password?:unknown}} */
		const parsed = JSON.parse(fs.readFileSync(options.credentialsFile, 'utf8'));
		const username = String(parsed.username ?? '').trim();
		const password = String(parsed.password ?? '');
		if (!username || !password) {
			throw new Error('credentials file must contain non-empty username and password');
		}
		return { username, password, source: 'private-file' };
	}
	const username = String(process.env[options.teacherUsernameEnv] ?? '').trim();
	const password = String(process.env[options.teacherPasswordEnv] ?? '');
	if (!username || !password) {
		throw new Error(
			`teacher credentials are required in ${options.teacherUsernameEnv} and ${options.teacherPasswordEnv}, or --credentials-file`
		);
	}
	return { username, password, source: 'environment' };
}

/**
 * @returns {{date:string,startTime:string,endTime:string,startMs:number,endMs:number}}
 */
function syntheticJakartaWindow() {
	const now = Date.now();
	const jakarta = new Date(now + 7 * 60 * 60 * 1000);
	const date = jakarta.toISOString().slice(0, 10);
	const start = new Date(now - 5 * 60 * 1000 + 7 * 60 * 60 * 1000);
	const end = new Date(start.getTime() + WORKLOAD_POLICY.examDurationMinutes * 60 * 1000);
	const time = (value) => value.toISOString().slice(11, 16);
	return {
		date,
		startTime: time(start),
		endTime: time(end),
		startMs: start.getTime() - 7 * 60 * 60 * 1000,
		endMs: end.getTime() - 7 * 60 * 60 * 1000
	};
}

/**
 * @param {string} base
 * @param {number} thresholdMs
 * @returns {Promise<void>}
 */
async function probeTarget(base, thresholdMs) {
	const started = performance.now();
	const response = await fetch(new URL('/health/live', base), {
		method: 'GET',
		headers: { accept: 'application/json' },
		redirect: 'error',
		signal: AbortSignal.timeout(thresholdMs)
	});
	const duration = performance.now() - started;
	if (response.status !== 200) {
		throw new Error(`/health/live returned ${response.status}`);
	}
	return duration;
}

/**
 * @param {object} report
 * @param {string|null} file
 */
function emitReport(report, file) {
	const serialized = `${JSON.stringify(report, null, 2)}\n`;
	if (file) {
		fs.mkdirSync(path.dirname(file), { recursive: true });
		fs.writeFileSync(file, serialized, 'utf8');
	}
	process.stdout.write(serialized);
}

/**
 * @param {string} message
 * @param {object} [extra]
 */
function emitError(message, extra = {}) {
	process.stderr.write(
		`${JSON.stringify({ ok: false, error: message, ...extra }, null, 2)}\n`
	);
}

/**
 * @param {ReturnType<typeof normalizeOptions>} options
 * @param {object} target
 * @param {object} summary
 * @returns {object}
 */
function dryRunReport(options, target, summary) {
	const scenario = summary.scenario;
	const scenarioPublic = publicScenario(summary);
	return {
		version: BENCH_VERSION,
		status: 'dry-run',
		mode: 'dry-run',
		generatedAt: new Date().toISOString(),
		noRequestSent: true,
		credentialsRead: false,
		safety: {
			origin: target.origin,
			loopback: target.loopback,
			stagingLike: target.stagingLike,
			allowlist: target.allowlist,
			productionRefused: false,
			redirectsFollowed: false
		},
		target: {
			baseUrl: options.baseUrl,
			examId: options.examId,
			provisionExam: options.examId === null,
			keepResources: options.keepResources
		},
		workload: scenarioPublic,
		requestPlan: {
			scheduledOnly: true,
			excludesFailuresAndRetries: true,
			byRoute: scenarioPublic.expected.byRoute,
			phases: scenarioPublic.expected.phases,
			measureRequestsPerSecond: roundOrNull(scenarioPublic.expected.measureRequestsPerSecond, 3),
			teacherViews: WORKLOAD_POLICY.teacherViews
		},
		lifecycle: {
			startBurstSeconds: options.startWindowSeconds,
			warmupSeconds: options.warmupSeconds,
			measuredSeconds: options.durationSeconds,
			totalSeconds: options.durationSeconds + options.warmupSeconds + options.startWindowSeconds,
			violationAtMeasurementFraction: 0.2,
			extensionAtMeasurementFraction: 0.4,
			reconnectAtMeasurementFraction: 0.6,
			reconnectOfflineSeconds: WORKLOAD_POLICY.reconnectOfflineSeconds,
			forceEndAtMeasurementFraction: 0.8,
			formSubmitted: false
		},
		cleanup: {
			planned: true,
			forceEndActiveAttempts: true,
			deleteCreatedExam: options.examId === null && !options.keepResources,
			logoutTeacher: true,
			note: 'Attempt rows remain in the disposable staging database; reset or delete only staging-owned data after the run.'
		},
		infrastructureMetrics: {
			status: 'not_collected',
			note: 'Cloud Run CPU, memory, instance count, billable seconds, database operations, egress and cold start require provider-side collection.'
		},
		cost: {
			status: 'not_computed',
			note: 'Supply observed metrics and verified operator prices to bench-cost.mjs; null prices are not replaced with invented values.',
			metricsTemplate: metricsTemplate('turso', 'candidate-rust-turso'),
			priceTemplate: priceTemplate()
		},
		limits: [
			'This is a plan, not a measured result.',
			'Unlock rate limits are per source address and exam; a single-source 150-student start burst may require an explicitly provisioned staging exemption. The harness never bypasses a 429.',
			'Workload identity, start offsets and jitter are deterministic for the seed; wall-clock request latency is not.',
			'No Google Form is opened or submitted and no production data is used.'
		],
		scenarioFingerprint: scenario.fingerprint,
		heartbeatExamplesMs: [
			jitteredDelay(WORKLOAD_POLICY.studentHeartbeatMs, 0),
			jitteredDelay(WORKLOAD_POLICY.studentHeartbeatMs, 0.5),
			jitteredDelay(WORKLOAD_POLICY.studentHeartbeatMs, 0.999999)
		],
		teacherDelayExamplesMs: [
			jitteredDelay(WORKLOAD_POLICY.teacherPollMs, 0),
			jitteredDelay(WORKLOAD_POLICY.teacherPollMs, 0.5),
			jitteredDelay(WORKLOAD_POLICY.teacherPollMs, 0.999999)
		]
	};
}

/**
 * @param {{
 *   options: ReturnType<typeof normalizeOptions>,
 *   target: object,
 *   summary: ReturnType<typeof scenarioSummary>,
 *   state: object,
 *   recorder: MetricsRecorder,
 *   startedAt: number,
 *   coldStartMs: number|null,
 *   credentialSource: string
 * }} input
 * @returns {object}
 */
function buildReport(input) {
	const { options, target, summary, state, recorder, startedAt, coldStartMs, credentialSource } = input;
	const all = recorder.summary();
	const measurement = recorder.summary('measure');
	const startBurst = recorder.summary('start');
	const setup = recorder.summary('setup');
	const cleanup = recorder.summary('cleanup');
	const records = recorder.records;
	const unexpectedServerErrors = records.filter(
		(record) => record.phase !== 'setup' && (record.timeout || record.errorClass === 'network')
	).length + records.filter((record) => (record.status ?? 0) >= 500).length;
	state.assertions.allStudentsUnlocked =
		state.attempts.size === summary.scenario.students.length;
	state.assertions.allStudentsHeartbeat =
		state.attempts.size > 0 &&
		[...state.attempts.values()].every((attempt) => attempt.heartbeats > 0);
	state.assertions.noUnexpectedServerErrors = unexpectedServerErrors === 0;
	const failures = [...state.failures];
	if (state.abortReason) failures.push(state.abortReason);
	if (unexpectedServerErrors > 0) {
		failures.push(`unexpected server errors, timeouts or network failures: ${unexpectedServerErrors}`);
	}

	const measurementSeconds = summary.scenario.measurementMs / 1000;
	const failureSamples = records
		.filter((record) => !record.ok)
		.slice(0, 20)
		.map((record) => ({
			route: record.route,
			phase: record.phase,
			status: record.status,
			errorClass: record.errorClass,
			timeout: record.timeout
		}));
	const assertionGaps = Object.entries(state.assertions)
		.filter(([, value]) => value !== true)
		.map(([name]) => name);
	const status = state.signal
		? 'interrupted'
		: failures.length > 0 || assertionGaps.length > 0
			? 'failed'
			: 'completed';
	const metrics = {
		students: summary.scenario.students.length,
		measuredDurationSeconds: measurementSeconds,
		workloadFingerprint: summary.scenario.fingerprint
	};

	return {
		version: BENCH_VERSION,
		status,
		mode: 'real',
		generatedAt: new Date().toISOString(),
		noRequestSent: false,
		safety: {
			origin: target.origin,
			loopback: target.loopback,
			stagingLike: target.stagingLike,
			allowlist: target.allowlist,
			productionRefused: false,
			redirectsFollowed: false
		},
		run: {
			runId: `bench-${summary.scenario.seed}-${summary.scenario.students.length}-${startedAt}`,
			startedAt: new Date(startedAt).toISOString(),
			finishedAt: state.finishedAt,
			examId: state.examId,
			examProvisioned: state.createdExamId !== null,
			teacherCredentialSource: credentialSource,
			teacherViews: WORKLOAD_POLICY.teacherViews,
			coldStartProbeMs: roundOrNull(coldStartMs, 2),
			coldStartSeparateRun: options.coldStart,
			maxInFlight: options.maxInFlight,
			timeoutMs: options.timeoutMs,
			maxRetries: options.maxRetries,
			keepResources: options.keepResources,
			abortReason: state.abortReason
		},
		workload: publicScenario(summary),
		observed: {
			measurement: {
				durationSeconds: measurementSeconds,
				requestCount: measurement.requestCount,
				requestsPerSecond: roundOrNull(measurement.requestCount / measurementSeconds, 4),
				byRoute: measurement.routes,
				statusCodes: measurement.statusCodes,
				failures: measurement.failures,
				timeouts: measurement.timeouts
			},
			startBurst,
			setup,
			cleanup,
			allPhases: all,
			unexpectedServerErrors,
			failureSamples,
			attemptsCreated: state.attempts.size,
			heartbeatCount: [...state.attempts.values()].reduce(
				(sum, attempt) => sum + attempt.heartbeats,
				0
			)
		},
		correctness: {
			assertions: { ...state.assertions },
			pass:
				status === 'completed' &&
				Object.values(state.assertions).every((value) => value === true),
			assertionGaps,
			failures
		},
		infrastructureMetrics: {
			status: 'not_collected',
			note: 'Cloud Run vCPU-seconds, GiB-seconds, request count, instance count, database operations, egress and provider billing counters must be collected from the provider for the same run window.',
			requiredCloudRunFields: [
				'vcpuSeconds',
				'gibSeconds',
				'requests',
				'egressGiB',
				'peakInstances',
				'billedInstanceSeconds'
			],
			requiredDatabaseFields: {
				firestore: ['reads', 'writes', 'deletes', 'storageGiBMonths', 'egressGiB'],
				turso: ['rowsRead', 'rowsWritten', 'storageGiBMonths', 'egressGiB']
			}
		},
		cost: {
			status: 'not_computed',
			note: 'This harness reports request latency and correctness only. Fill a metrics template with provider-observed usage and verified unit prices, then run bench-cost.mjs.',
			metricsTemplates: {
				firestore: metricsTemplate('firestore', 'baseline-bun-firestore', metrics),
				turso: metricsTemplate('turso', 'candidate-rust-turso', metrics)
			},
			priceTemplate: priceTemplate()
		},
		cleanup: state.cleanup,
		limits: [
			'No measured performance or cost result is claimed until a real staging run and provider-side metrics exist.',
			'Latency percentiles cover HTTP request time observed by this driver, not database query time or client rendering.',
			'Cloud Run and database billing counters are external; this harness cannot read them from the application API.',
			'Unlock and login rate limits are per source address. The harness records a 429 and stops rather than bypassing the limit.',
			'No Google Form was opened or submitted. No webhook message is intentionally generated by this harness.',
			'Cleanup force-ends synthetic attempts and deletes only the exam this harness created. Attempt rows remain in the disposable staging database.'
		]
	};
}

/**
 * @param {ReturnType<typeof normalizeOptions>} options
 * @param {object} target
 * @param {ReturnType<typeof scenarioSummary>} summary
 * @returns {Promise<object>}
 */
async function runBenchmark(options, target, summary) {
	const scenario = summary.scenario;
	const credentials = loadTeacherCredentials(options);
	const recorder = new MetricsRecorder();
	const limiter = createLimiter(options.maxInFlight);
	const startedAt = Date.now();
	let cleanupMode = false;
	const state = {
		stop: false,
		signal: null,
		abortReason: null,
		attempts: new Map(),
		assertions: {
			teacherLogin: false,
			examReady: false,
			allStudentsUnlocked: false,
			allStudentsHeartbeat: false,
			violationObserved: false,
			extensionObserved: false,
			reconnectObserved: false,
			forceEndObserved: false,
			noUnexpectedServerErrors: false
		},
		failures: [],
		initializedAt: null,
		finishedAt: null,
		createdExamId: null,
		examId: null,
		pin: null,
		teacherSession: null,
		coldStartMs: null,
		cleanup: {
			attempted: false,
			forceEndedAttempts: 0,
			failedForceEnds: 0,
			deletedExam: false,
			deleteExamFailed: false,
			loggedOut: false,
			notes: []
		}
	};
	const isStopped = () => state.stop && !cleanupMode;
	const http = new BenchHttp({
		origin: target.origin,
		timeoutMs: options.timeoutMs,
		maxRetries: options.maxRetries,
		limiter,
		recorder,
		startEpochMs: startedAt,
		scenario,
		isStopped
	});

	const fail = (message) => {
		state.failures.push(message);
	};

	const request = async (requestOptions) => {
		const response = await http.request(requestOptions);
		if (response.status === 429 && requestOptions.route === 'unlock') {
			state.abortReason =
				'unlock returned 429: per-address rate limiting blocks a single-source start burst. Use an explicitly approved staging exemption or pre-provisioned attempts; the harness does not bypass limits.';
			state.stop = true;
		}
		return response;
	};

	const requireOk = async (requestOptions, failureMessage) => {
		const response = await request(requestOptions);
		if (!response.ok) {
			fail(
				`${failureMessage} (route=${requestOptions.route}, status=${response.status ?? 'none'}, error=${response.errorClass ?? 'http'})`
			);
		}
		return response;
	};

	const teacherRequest = (pathValue, requestOptions = {}) =>
		request({
			method: 'GET',
			path: pathValue,
			session: state.teacherSession,
			route: requestOptions.route ?? 'teacher',
			...requestOptions
		});

	const onSignal = (signal) => {
		state.signal = signal;
		state.stop = true;
	};
	process.once('SIGINT', onSignal);
	process.once('SIGTERM', onSignal);
	process.once('SIGHUP', onSignal);

	try {
		if (options.coldStart) {
			try {
				state.coldStartMs = await probeTarget(target.origin, options.timeoutMs);
				recorder.record({
					route: 'health-cold',
					phase: 'setup',
					durationMs: state.coldStartMs,
					status: 200,
					ok: true,
					timeout: false,
					retryCount: 0,
					errorClass: null
				});
			} catch (error) {
				fail(`cold-start health probe failed: ${error.message}`);
				state.stop = true;
			}
		}

		if (!state.stop) {
			const live = await requireOk(
				{ method: 'GET', path: '/health/live', route: 'health-live', phase: 'setup' },
				'health check failed'
			);
			if (!live.ok) state.stop = true;
		}
		if (!state.stop) {
			const ready = await requireOk(
				{ method: 'GET', path: '/health/ready', route: 'health-ready', phase: 'setup' },
				'readiness check failed'
			);
			if (!ready.ok) state.stop = true;
		}

		if (!state.stop) {
			const loginResponse = await request({
				method: 'POST',
				path: '/api/login',
				body: { username: credentials.username, password: credentials.password },
				route: 'login',
				phase: 'setup'
			});
			if (!loginResponse.ok) {
				fail(`teacher login failed (status=${loginResponse.status ?? 'none'})`);
				if (loginResponse.status === 429) {
					state.abortReason =
						'login returned 429: wait for the login rate-limit window to reset before rerunning.';
				}
				state.stop = true;
			} else {
				const cookie = extractSessionCookie(loginResponse.setCookieHeaders ?? []);
				if (!cookie) {
					fail('teacher login succeeded without a __session cookie');
					state.stop = true;
				} else {
					state.teacherSession = cookie;
					state.assertions.teacherLogin = true;
				}
			}
		}

		if (!state.stop && options.examId) {
			const examsResponse = await teacherRequest('/api/exams', {
				route: 'exam-lookup',
				phase: 'setup'
			});
			if (!examsResponse.ok) {
				fail(`exam lookup failed (status=${examsResponse.status ?? 'none'})`);
			} else {
				const exams = Array.isArray(examsResponse.body?.exams) ? examsResponse.body.exams : [];
				const exam = exams.find((candidate) => candidate.id === options.examId);
				if (!exam) {
					fail(`exam ${options.examId} was not found on the target`);
				} else {
					state.examId = exam.id;
					state.pin = typeof exam.pin === 'string' ? exam.pin : String(exam.pin ?? '');
					if (!state.pin) fail('existing exam did not expose a teacher PIN');
					let formUrl = typeof exam.url === 'string' ? exam.url : '';
					if (!formUrl && exam.usesGlobalUrl) {
						const settings = await teacherRequest('/api/settings', {
							route: 'settings-lookup',
							phase: 'setup'
						});
						formUrl = settings.body?.settings?.googleFormUrl ?? '';
						if (!settings.ok) fail('global form settings lookup failed');
					}
					if (!formUrl) {
						fail('existing exam has no form URL and no configured global form; student unlock would fail');
					}
					if (state.examId && state.pin && formUrl) state.assertions.examReady = true;
				}
			}
		}

		if (!state.stop && !options.examId) {
			const window = syntheticJakartaWindow();
			const pin = String(100000 + (options.seed % 900000));
			const created = await request({
				method: 'POST',
				path: '/api/exams',
				body: {
					subject: `Benchmark Sintetis ${options.seed}`,
					date: window.date,
					startTime: window.startTime,
					endTime: window.endTime,
					duration: WORKLOAD_POLICY.examDurationMinutes,
					pin,
					url: SYNTHETIC_FORM_URL
				},
				session: state.teacherSession,
				route: 'exam-create',
				phase: 'setup'
			});
			if (!created.ok) {
				fail(`synthetic exam creation failed (status=${created.status ?? 'none'})`);
			} else {
				state.createdExamId = created.body?.id ?? null;
				state.examId = created.body?.id ?? null;
				state.pin = created.body?.pin ?? pin;
				if (!state.examId) fail('synthetic exam creation returned no exam id');
				else state.assertions.examReady = true;
			}
		}

		if (state.failures.length > 0 || state.stop) {
			if (!state.abortReason && state.failures.length > 0) {
				state.abortReason = 'setup failed; workload was not started';
			}
			state.stop = true;
		} else {
			const runStart = Date.now();
			state.initializedAt = new Date(runStart).toISOString();
			http.startEpochMs = runStart;
			const runEnd = runStart + scenario.totalMs;
			state.assertions.examReady = Boolean(state.examId && state.pin);
			state.assertions.teacherLogin = Boolean(state.teacherSession);
			const actors = [];

			const handlePollFailure = (route, response) => {
				if (response.ok) return false;
				fail(`${route} poll failed (status=${response.status ?? 'none'})`);
				if (response.status === 401 || response.status === 403) {
					state.abortReason = 'teacher polling lost authorization';
					state.stop = true;
					return true;
				}
				return false;
			};

			const monitorActor = async () => {
				await sleepUntil(runStart, isStopped);
				if (state.stop) return;
				const snapshot = await teacherRequest('/api/teacher/monitoring', {
					route: 'monitor-snapshot'
				});
				if (handlePollFailure('monitor-snapshot', snapshot)) return;
				const random = streamRandom(scenario.seed, 'monitor-poll');
				let since = null;
				let lastFullAt = Date.now();
				while (!state.stop && Date.now() < runEnd) {
					await sleep(jitteredDelay(WORKLOAD_POLICY.teacherPollMs, random()), isStopped);
					if (state.stop || Date.now() >= runEnd) return;
					const full = !since || Date.now() - lastFullAt >= 60_000;
					const path = full
						? '/api/attempts?status=open&limit=500'
						: `/api/attempts?status=open&limit=500&since=${encodeURIComponent(since)}`;
					const response = await teacherRequest(path, {
						route: full ? 'monitor-full' : 'monitor-delta'
					});
					if (handlePollFailure(full ? 'monitor-full' : 'monitor-delta', response)) return;
					since = typeof response.body?.nextSince === 'string' ? response.body.nextSince : null;
					if (full) lastFullAt = Date.now();
				}
			};

			const dashboardActor = async () => {
				await sleepUntil(runStart, isStopped);
				if (state.stop) return;
				const random = streamRandom(scenario.seed, 'dashboard-poll');
				while (!state.stop && Date.now() < runEnd) {
					const response = await teacherRequest('/api/teacher/dashboard', {
						route: 'dashboard'
					});
					if (handlePollFailure('dashboard', response)) return;
					await sleep(jitteredDelay(WORKLOAD_POLICY.teacherPollMs, random()), isStopped);
				}
			};

			actors.push(monitorActor(), dashboardActor());

			for (const student of scenario.students) {
				actors.push(
					(async () => {
						const random = streamRandom(scenario.seed ^ student.index, `heartbeat-${student.index}`);
						await sleepUntil(runStart + student.startOffsetMs, isStopped);
						if (state.stop) return;
						const unlock = await request({
							method: 'POST',
							path: `/api/exams/${encodeURIComponent(state.examId)}/unlock`,
							body: {
								pin: state.pin,
								studentName: student.name,
								nisn: student.nisn,
								clientId: student.clientId
							},
							route: 'unlock'
						});
						if (!unlock.ok) {
							fail(
								`student ${student.nisn} unlock failed (status=${unlock.status ?? 'none'})`
							);
							return;
						}
						const attemptId = unlock.body?.attempt?.id;
						if (typeof attemptId !== 'string' || !attemptId) {
							fail(`student ${student.nisn} unlock returned no attempt id`);
							return;
						}
						const attempt = {
							id: attemptId,
							clientId: student.clientId,
							status: unlock.body?.attempt?.status ?? 'active',
							finished: false,
							heartbeats: 0
						};
						state.attempts.set(student.index, attempt);
						let reconnectHandled = false;
						let heartbeatFailures = 0;

						while (!state.stop && Date.now() < runEnd) {
							await sleep(jitteredDelay(WORKLOAD_POLICY.studentHeartbeatMs, random()), isStopped);
							if (state.stop) return;
							const now = Date.now();
							if (now >= runEnd) return;
							if (
								student.index === scenario.workflow.reconnectStudentIndex &&
								!reconnectHandled &&
								now >= runStart + scenario.workflow.reconnectAtMs
							) {
								reconnectHandled = true;
								await sleep(scenario.workflow.reconnectOfflineMs, isStopped);
								if (state.stop) return;
								const resume = await request({
									method: 'POST',
									path: `/api/attempts/${encodeURIComponent(attempt.id)}/resume`,
									body: { clientId: student.clientId },
									route: 'resume'
								});
								if (!resume.ok) {
									fail(`reconnect resume failed (status=${resume.status ?? 'none'})`);
								} else {
									state.assertions.reconnectObserved = true;
									const status = resume.body?.attempt?.status;
									if (status === 'finished' || status === 'expired') {
										attempt.status = status;
										attempt.finished = true;
										return;
									}
								}
								continue;
							}
							const heartbeat = await request({
								method: 'POST',
								path: `/api/attempts/${encodeURIComponent(attempt.id)}/heartbeat`,
								body: { clientId: student.clientId },
								route: 'heartbeat'
							});
							if (!heartbeat.ok) {
								heartbeatFailures += 1;
								fail(`heartbeat failed (status=${heartbeat.status ?? 'none'})`);
								if (heartbeatFailures >= 3) return;
								continue;
							}
							heartbeatFailures = 0;
							attempt.heartbeats += 1;
							const status = heartbeat.body?.attempt?.status;
							if (status === 'finished' || status === 'expired') {
								attempt.status = status;
								attempt.finished = true;
								return;
							}
						}
					})()
				);
			}

			actors.push(
				(async () => {
					const waitForAttempt = async (index, deadline) => {
						while (!state.stop && Date.now() < deadline) {
							if (state.attempts.has(index)) return state.attempts.get(index);
							await sleep(100, isStopped);
						}
						return state.attempts.get(index) ?? null;
					};

					await sleepUntil(runStart + scenario.workflow.violationAtMs, isStopped);
					if (state.stop) return;
					const violationAttempt = await waitForAttempt(
						scenario.workflow.violationStudentIndex,
						runStart + scenario.workflow.extensionAtMs
					);
					if (!violationAttempt) {
						fail('violation target attempt was not available');
					} else {
						const violation = await request({
							method: 'POST',
							path: `/api/attempts/${encodeURIComponent(violationAttempt.id)}/violations`,
							body: { clientId: violationAttempt.clientId, reason: scenario.workflow.reason },
							route: 'violation'
						});
						if (!violation.ok) {
							fail(`synthetic violation failed (status=${violation.status ?? 'none'})`);
						} else {
							state.assertions.violationObserved =
								Number(violation.body?.violations ?? 0) > 0;
							if (!state.assertions.violationObserved) {
								fail('synthetic violation did not increment the counter');
							}
						}
					}

					await sleepUntil(runStart + scenario.workflow.extensionAtMs, isStopped);
					if (state.stop) return;
					const extensionAttempt = await waitForAttempt(
						scenario.workflow.extensionStudentIndex,
						runStart + scenario.workflow.reconnectAtMs
					);
					if (!extensionAttempt) {
						fail('extension target attempt was not available');
					} else {
						const extension = await request({
							method: 'POST',
							path: `/api/attempts/${encodeURIComponent(extensionAttempt.id)}/extend`,
							body: {
								minutes: scenario.workflow.extensionMinutes,
								reason: scenario.workflow.reason
							},
							session: state.teacherSession,
							route: 'extension'
						});
						if (!extension.ok) {
							fail(`synthetic extension failed (status=${extension.status ?? 'none'})`);
						} else {
							state.assertions.extensionObserved =
								Number(extension.body?.attempt?.extensionCount ?? 0) >= 1;
							if (!state.assertions.extensionObserved) {
								fail('synthetic extension did not increment extensionCount');
							}
						}
					}

					await sleepUntil(runStart + scenario.workflow.forceEndAtMs, isStopped);
					if (state.stop) return;
					const forceEndAttempt = await waitForAttempt(
						scenario.workflow.forceEndStudentIndex,
						runEnd
					);
					if (!forceEndAttempt) {
						fail('force-end target attempt was not available');
					} else {
						const forceEnd = await request({
							method: 'POST',
							path: `/api/attempts/${encodeURIComponent(forceEndAttempt.id)}/force-end`,
							session: state.teacherSession,
							route: 'force-end'
						});
						if (!forceEnd.ok) {
							fail(`synthetic force-end failed (status=${forceEnd.status ?? 'none'})`);
						} else {
							state.assertions.forceEndObserved =
								forceEnd.body?.attempt?.status === 'finished';
							if (!state.assertions.forceEndObserved) {
								fail('synthetic force-end did not return finished status');
							}
							forceEndAttempt.finished = true;
							forceEndAttempt.status = 'finished';
						}
					}
				})()
			);

			await sleep(scenario.totalMs, isStopped);
			state.stop = true;
			await Promise.allSettled(actors);
		}
	} finally {
		state.finishedAt = new Date().toISOString();
		cleanupMode = true;
		state.cleanup.attempted = true;
		if (options.keepResources) {
			state.cleanup.notes.push('--keep-resources set; live synthetic attempts and created exam were retained');
		} else {
			if (state.teacherSession && state.attempts.size > 0) {
				const unfinished = [...state.attempts.values()].filter((attempt) => !attempt.finished);
				const results = await Promise.allSettled(
					unfinished.map((attempt) =>
						request({
							method: 'POST',
							path: `/api/attempts/${encodeURIComponent(attempt.id)}/force-end`,
							session: state.teacherSession,
							route: 'cleanup-force-end',
							phase: 'cleanup'
						})
					)
				);
				for (const result of results) {
					if (result.status === 'fulfilled' && result.value.ok) {
						state.cleanup.forceEndedAttempts += 1;
					} else {
						state.cleanup.failedForceEnds += 1;
					}
				}
				if (state.cleanup.failedForceEnds > 0) {
					fail(
						`cleanup failed to force-end ${state.cleanup.failedForceEnds} synthetic attempt(s)`
					);
				}
			}
			if (state.createdExamId && state.teacherSession) {
				const deleted = await request({
					method: 'DELETE',
					path: `/api/exams/${encodeURIComponent(state.createdExamId)}`,
					session: state.teacherSession,
					route: 'cleanup-delete-exam',
					phase: 'cleanup'
				});
				state.cleanup.deletedExam = deleted.ok;
				state.cleanup.deleteExamFailed = !deleted.ok;
				if (!deleted.ok) fail('cleanup failed to delete the synthetic exam created by this run');
			}
			if (state.teacherSession) {
				const logout = await request({
					method: 'POST',
					path: '/api/logout',
					session: state.teacherSession,
					route: 'cleanup-logout',
					phase: 'cleanup'
				});
				state.cleanup.loggedOut = logout.ok;
				if (!logout.ok) fail('cleanup failed to log out the synthetic teacher session');
			}
		}
		state.cleanup.notes.push(
			'attempt rows remain in the disposable staging database; reset or delete only staging-owned data after the run'
		);
		process.removeListener('SIGINT', onSignal);
		process.removeListener('SIGTERM', onSignal);
		process.removeListener('SIGHUP', onSignal);
	}

	return buildReport({
		options,
		target,
		summary,
		state,
		recorder,
		startedAt,
		coldStartMs: state.coldStartMs,
		credentialSource: credentials.source
	});
}

/**
 * @returns {Promise<number>}
 */
async function main() {
	let options;
	try {
		const args = parseArgs(process.argv.slice(2));
		if (args['--help'] === true) {
			process.stdout.write(HELP);
			return EXIT_OK;
		}
		options = normalizeOptions(args);
	} catch (error) {
		emitError(error.message, { usage: true });
		return EXIT_USAGE;
	}

	let target;
	let summary;
	try {
		target = assertBenchTarget(options.baseUrl, options.allowOrigins);
		summary = scenarioSummary(options);
	} catch (error) {
		emitError(error.message, {
			usage: true,
			refused: true,
			target: options.baseUrl,
			allowOrigins: options.allowOrigins
		});
		return EXIT_USAGE;
	}

	if (options.dryRun) {
		const report = dryRunReport(options, target, summary);
		emitReport(report, options.jsonOut);
		return EXIT_OK;
	}

	try {
		const report = await runBenchmark(options, target, summary);
		emitReport(report, options.jsonOut);
		if (report.status === 'interrupted') return EXIT_INTERRUPTED;
		return report.status === 'completed' ? EXIT_OK : EXIT_FAILED;
	} catch (error) {
		emitError(error.message, { usage: false });
		return EXIT_FAILED;
	}
}

const isDirectRun =
	process.argv[1] !== undefined &&
	path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));

if (isDirectRun) {
	main()
		.then((code) => {
			process.exitCode = code;
		})
		.catch((error) => {
			emitError(error?.message ?? 'unexpected benchmark failure');
			process.exitCode = EXIT_FAILED;
		});
}

export { parseArgs, normalizeOptions, scenarioSummary, publicScenario, dryRunReport, runBenchmark };
export { HELP, EXIT_OK, EXIT_FAILED, EXIT_USAGE, EXIT_INTERRUPTED };
