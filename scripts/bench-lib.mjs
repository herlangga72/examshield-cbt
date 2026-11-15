/**
 * Shared helpers for the staging benchmark harness.
 *
 * This module deliberately has no side effects and performs no network I/O.
 * It defines the synthetic workload, target-safety rules, latency summaries and
 * transparent cost arithmetic used by `bench-loadtest.mjs` and
 * `bench-cost.mjs`.
 *
 * Nothing in this repository claims a measured performance or cost result until
 * an operator runs the harness against an explicitly allowlisted staging origin
 * and supplies observed provider metrics and verified unit prices.
 */

import { createHash } from 'node:crypto';

export const BENCH_VERSION = 'examshield-bench-1';
export const SEED_DEFAULT = 12345;
export const ALLOWED_STUDENT_COUNTS = Object.freeze([20, 150]);
export const IDENTITY_POOL_SIZE = 150;

export const WORKLOAD_POLICY = Object.freeze({
	studentHeartbeatMs: 8_000,
	teacherPollMs: 30_000,
	jitterRatio: 0.2,
	startWindowSeconds: 120,
	warmupSeconds: 60,
	measurementSeconds: 900,
	reconnectOfflineSeconds: 20,
	teacherViews: 2,
	examDurationMinutes: 90
});

/** Known production identifiers documented by this repository. */
const PRODUCTION_HOST_MARKERS = Object.freeze([
	'examshield-cbt-2026',
	'examshield-cbt-2026.web.app',
	'examshield-cbt-2026.firebaseapp.com'
]);

const PRODUCTION_LABELS = Object.freeze(['prod', 'production']);

const LOOPBACK_HOSTS = Object.freeze(['localhost', '127.0.0.1', '[::1]', '::1']);

/**
 * Deterministic small PRNG. The algorithm is fixed so a seed produces the same
 * start offsets and jitter sequence on every machine and Node version.
 * @param {number} seed
 * @returns {() => number}
 */
export function mulberry32(seed) {
	let state = seed >>> 0;
	return function next() {
		state = (state + 0x6d2b79f5) >>> 0;
		let value = state;
		value = Math.imul(value ^ (value >>> 15), value | 1);
		value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
		return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
	};
}

/**
 * Build a stable random stream from the run seed and a purpose label.
 * @param {number} seed
 * @param {string} label
 * @returns {() => number}
 */
export function streamRandom(seed, label) {
	const digest = createHash('sha256').update(`${seed}:${label}`).digest();
	return mulberry32(digest.readUInt32BE(0));
}

/**
 * The same jitter formula as the client: +/-20 percent, rounded to milliseconds.
 * @param {number} baseMs
 * @param {number} random in [0, 1)
 * @param {number} [ratio]
 * @returns {number}
 */
export function jitteredDelay(baseMs, random, ratio = WORKLOAD_POLICY.jitterRatio) {
	const bounded = Math.min(Math.max(random, 0), 0.999999);
	return Math.round(baseMs * (1 + (bounded * 2 - 1) * ratio));
}

/**
 * @param {number} baseMs
 * @param {number} random
 * @returns {number}
 */
export function studentDelay(baseMs = WORKLOAD_POLICY.studentHeartbeatMs, random = 0.5) {
	return jitteredDelay(baseMs, random);
}

/**
 * @param {number} baseMs
 * @param {number} random
 * @returns {number}
 */
export function teacherDelay(baseMs = WORKLOAD_POLICY.teacherPollMs, random = 0.5) {
	return jitteredDelay(baseMs, random);
}

/**
 * @param {number} value
 * @returns {boolean}
 */
function isPositiveInteger(value) {
	return Number.isInteger(value) && value > 0;
}

/**
 * @param {string} raw
 * @returns {URL}
 */
function parseHttpUrl(raw) {
	let url;
	try {
		url = new URL(String(raw));
	} catch {
		throw new Error('base URL must be an absolute http(s) URL');
	}
	if (url.protocol !== 'http:' && url.protocol !== 'https:') {
		throw new Error('base URL must use http or https');
	}
	if (url.username || url.password) {
		throw new Error('base URL must not contain credentials');
	}
	if (url.pathname !== '/' || url.search || url.hash) {
		throw new Error('base URL must be an origin only (no path, query or fragment)');
	}
	return url;
}

/**
 * Normalize one allowlisted origin. The value must be scheme + authority only.
 * @param {string} raw
 * @returns {string}
 */
export function normalizeAllowedOrigin(raw) {
	return parseHttpUrl(raw).origin;
}

/**
 * Parse a comma-separated or repeated allowlist.
 * @param {string|string[]|undefined} value
 * @returns {string[]}
 */
export function parseAllowOrigins(value) {
	const values = Array.isArray(value) ? value : String(value ?? '').split(',');
	const origins = values
		.map((entry) => entry.trim())
		.filter(Boolean)
		.map(normalizeAllowedOrigin);
	return [...new Set(origins)];
}

/**
 * @param {string} hostname
 * @returns {boolean}
 */
export function isLoopbackHostname(hostname) {
	const normalized = hostname.toLowerCase();
	return LOOPBACK_HOSTS.includes(normalized) || normalized.endsWith('.localhost');
}

/**
 * Detects obvious production targets, not every possible production host.
 * Callers must still opt in with an explicit allowlist.
 * @param {string} hostname
 * @returns {string|null} reason
 */
export function productionHostReason(hostname) {
	const host = hostname.toLowerCase();
	for (const marker of PRODUCTION_HOST_MARKERS) {
		if (host === marker || host.endsWith(`.${marker}`)) {
			return `host matches documented production identifier ${marker}`;
		}
	}
	const labels = host.split('.');
	for (const label of labels) {
		if (PRODUCTION_LABELS.includes(label)) {
			return `host label "${label}" indicates production`;
		}
		if (label.startsWith('prod-') || label.endsWith('-prod')) {
			return `host label "${label}" indicates production`;
		}
		if (label.startsWith('production-') || label.endsWith('-production')) {
			return `host label "${label}" indicates production`;
		}
	}
	return null;
}

/**
 * Assert that a target is explicitly allowlisted, non-production and safe for
 * synthetic benchmark traffic. This runs before any request, including dry-run
 * validation and health probes.
 *
 * @param {string} baseUrl
 * @param {string|string[]} allowedOrigins
 * @returns {{
 *   origin: string,
 *   hostname: string,
 *   loopback: boolean,
 *   stagingLike: boolean,
 *   allowlist: string[]
 * }}
 */
export function assertBenchTarget(baseUrl, allowedOrigins) {
	const url = parseHttpUrl(baseUrl);
	const allowlist = parseAllowOrigins(allowedOrigins);
	if (allowlist.length === 0) {
		throw new Error(
			'explicit --allow-origin (or BENCH_ALLOWED_ORIGINS) is required; the benchmark never targets an origin by default'
		);
	}
	if (!allowlist.includes(url.origin)) {
		throw new Error(
			`target origin ${url.origin} is not in the explicit allowlist (${allowlist.join(', ')})`
		);
	}

	const loopback = isLoopbackHostname(url.hostname);
	const productionReason = productionHostReason(url.hostname);
	if (productionReason) {
		throw new Error(`refusing production target ${url.origin}: ${productionReason}`);
	}
	if (!loopback && url.protocol !== 'https:') {
		throw new Error('non-loopback benchmark targets must use https');
	}

	const stagingLike = /(^|[.-])(staging|stage|test|uat|preview|ephemeral)([.-]|$)/i.test(
		url.hostname
	);
	return {
		origin: url.origin,
		hostname: url.hostname,
		loopback,
		stagingLike,
		allowlist
	};
}

/**
 * @param {number} count
 * @param {number} seed
 * @returns {Array<{index:number,name:string,nisn:string,clientId:string}>}
 */
export function syntheticIdentities(count = IDENTITY_POOL_SIZE, seed = SEED_DEFAULT) {
	if (!Number.isInteger(count) || count < 1 || count > IDENTITY_POOL_SIZE) {
		throw new Error(`identity count must be an integer from 1 to ${IDENTITY_POOL_SIZE}`);
	}
	if (!Number.isInteger(seed) || seed < 0) {
		throw new Error('seed must be a non-negative integer');
	}
	const students = [];
	for (let index = 0; index < count; index += 1) {
		const number = String(index + 1).padStart(3, '0');
		students.push({
			index,
			name: `Siswa Uji ${number}`,
			nisn: `SYN-${number}`,
			clientId: `bench-${seed}-${number}`
		});
	}
	return students;
}

/**
 * @param {{
 *   students?: number,
 *   seed?: number,
 *   startWindowSeconds?: number,
 *   warmupSeconds?: number,
 *   durationSeconds?: number
 * }} [options]
 */
export function buildScenario(options = {}) {
	const studentsCount = options.students ?? 20;
	const seed = options.seed ?? SEED_DEFAULT;
	const startWindowSeconds = options.startWindowSeconds ?? WORKLOAD_POLICY.startWindowSeconds;
	const warmupSeconds = options.warmupSeconds ?? WORKLOAD_POLICY.warmupSeconds;
	const durationSeconds = options.durationSeconds ?? WORKLOAD_POLICY.measurementSeconds;

	if (!ALLOWED_STUDENT_COUNTS.includes(studentsCount)) {
		throw new Error(
			`--students must be one of ${ALLOWED_STUDENT_COUNTS.join(', ')} for the approved 20/150 workload`
		);
	}
	if (!isPositiveInteger(durationSeconds)) {
		throw new Error('durationSeconds must be a positive integer');
	}
	if (!Number.isInteger(startWindowSeconds) || startWindowSeconds < 0) {
		throw new Error('startWindowSeconds must be a non-negative integer');
	}
	if (!Number.isInteger(warmupSeconds) || warmupSeconds < 0) {
		throw new Error('warmupSeconds must be a non-negative integer');
	}

	const startWindowMs = startWindowSeconds * 1000;
	const warmupMs = warmupSeconds * 1000;
	const measurementMs = durationSeconds * 1000;
	const measurementStartMs = startWindowMs + warmupMs;
	const measurementEndMs = measurementStartMs + measurementMs;
	const totalMs = measurementEndMs;

	const startRandom = streamRandom(seed, 'start-offset');
	const students = syntheticIdentities(IDENTITY_POOL_SIZE, seed)
		.slice(0, studentsCount)
		.map((student, offset) => ({
			...student,
			startOffsetMs: Math.floor(startRandom() * (startWindowMs + 1))
		}))
		.sort((left, right) => left.startOffsetMs - right.startOffsetMs || left.index - right.index);

	const target = (index) => {
		if (students.length <= index) return null;
		return students[Math.min(index, students.length - 1)].index;
	};

	const workflow = {
		violationAtMs: measurementStartMs + Math.floor(measurementMs * 0.2),
		extensionAtMs: measurementStartMs + Math.floor(measurementMs * 0.4),
		reconnectAtMs: measurementStartMs + Math.floor(measurementMs * 0.6),
		forceEndAtMs: measurementStartMs + Math.floor(measurementMs * 0.8),
		reconnectOfflineMs: WORKLOAD_POLICY.reconnectOfflineSeconds * 1000,
		violationStudentIndex: target(2),
		reconnectStudentIndex: target(6),
		forceEndStudentIndex: target(8),
		extensionStudentIndex: target(10),
		reason: 'benchmark synthetic lifecycle event',
		extensionMinutes: 1
	};

	const expected = estimateScenarioRequests({
		students,
		totalMs,
		startWindowMs,
		measurementStartMs,
		measurementEndMs,
		seed
	});
	const fingerprint = scenarioFingerprint({
		seed,
		studentsCount,
		startWindowSeconds,
		warmupSeconds,
		durationSeconds,
		workflow,
		students
	});

	return {
		version: BENCH_VERSION,
		seed,
		students,
		identifierPoolSize: IDENTITY_POOL_SIZE,
		teacherViews: WORKLOAD_POLICY.teacherViews,
		startWindowMs,
		warmupMs,
		measurementMs,
		measurementStartMs,
		measurementEndMs,
		totalMs,
		workflow,
		expected,
		fingerprint,
		policy: { ...WORKLOAD_POLICY }
	};
}

/**
 * Estimate scheduled request volume without sending requests. This is a plan,
 * not a measured result; retries and failures are excluded.
 * @param {{
 *   students: Array<{startOffsetMs:number,index:number}>,
 *   totalMs: number,
 *   startWindowMs: number,
 *   measurementStartMs: number,
 *   measurementEndMs: number,
 *   seed: number
 * }} input
 */
function estimateScenarioRequests(input) {
	const byRoute = {
		unlock: { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		heartbeat: { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		resume: { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		violation: { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		extension: { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		'force-end': { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		'monitor-snapshot': { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		'monitor-full': { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		'monitor-delta': { start: 0, warmup: 0, measure: 0, cleanup: 0 },
		dashboard: { start: 0, warmup: 0, measure: 0, cleanup: 0 }
	};

	const phaseFor = (timeMs) => {
		if (timeMs < input.startWindowMs) return 'start';
		if (timeMs < input.measurementStartMs) return 'warmup';
		if (timeMs < input.measurementEndMs) return 'measure';
		return 'cleanup';
	};

	for (const student of input.students) {
		byRoute.unlock[phaseFor(student.startOffsetMs)] += 1;
		const random = streamRandom(input.seed ^ student.index, `heartbeat-${student.index}`);
		let next = student.startOffsetMs + jitteredDelay(WORKLOAD_POLICY.studentHeartbeatMs, random());
		while (next < input.totalMs) {
			byRoute.heartbeat[phaseFor(next)] += 1;
			next += jitteredDelay(WORKLOAD_POLICY.studentHeartbeatMs, random());
		}
	}

	byRoute.resume.measure = 1;
	byRoute.violation.measure = 1;
	byRoute.extension.measure = 1;
	byRoute['force-end'].measure = 1;

	const monitorRandom = streamRandom(input.seed, 'monitor-poll');
	let monitorAt = 0;
	let monitorFirst = true;
	let monitorLastFullAt = 0;
	while (monitorAt < input.totalMs) {
		let key;
		if (monitorFirst) {
			key = 'monitor-snapshot';
			monitorFirst = false;
			monitorLastFullAt = monitorAt;
		} else if (monitorAt - monitorLastFullAt >= 60_000) {
			key = 'monitor-full';
			monitorLastFullAt = monitorAt;
		} else {
			key = 'monitor-delta';
		}
		byRoute[key][phaseFor(monitorAt)] += 1;
		monitorAt += jitteredDelay(WORKLOAD_POLICY.teacherPollMs, monitorRandom());
	}

	const dashboardRandom = streamRandom(input.seed, 'dashboard-poll');
	let dashboardAt = 0;
	while (dashboardAt < input.totalMs) {
		byRoute.dashboard[phaseFor(dashboardAt)] += 1;
		dashboardAt += jitteredDelay(WORKLOAD_POLICY.teacherPollMs, dashboardRandom());
	}

	const phases = ['start', 'warmup', 'measure', 'cleanup'];
	const totals = Object.fromEntries(phases.map((phase) => [phase, 0]));
	for (const route of Object.values(byRoute)) {
		for (const phase of phases) totals[phase] += route[phase];
	}
	const measureSeconds = (input.measurementEndMs - input.measurementStartMs) / 1000;
	return {
		byRoute,
		phases: totals,
		measureSeconds,
		measureRequestsPerSecond: totals.measure / measureSeconds
	};
}

/**
 * @param {object} scenario
 * @returns {string}
 */
export function scenarioFingerprint(scenario) {
	const stable = JSON.stringify(scenario);
	return createHash('sha256').update(stable).digest('hex');
}

/**
 * @param {string} value
 * @returns {string}
 */
export function sha256(value) {
	return createHash('sha256').update(String(value)).digest('hex');
}

/**
 * @param {number} elapsedMs
 * @param {{startWindowMs:number, measurementStartMs:number, measurementEndMs:number}} scenario
 * @returns {'start'|'warmup'|'measure'|'cleanup'}
 */
export function phaseForElapsed(elapsedMs, scenario) {
	if (elapsedMs < scenario.startWindowMs) return 'start';
	if (elapsedMs < scenario.measurementStartMs) return 'warmup';
	if (elapsedMs < scenario.measurementEndMs) return 'measure';
	return 'cleanup';
}

/**
 * Linear-interpolated percentile. Values are sorted ascending. An empty input
 * returns null rather than zero so callers cannot report a false measurement.
 * @param {number[]} samples
 * @param {number} percentile in [0, 1]
 * @returns {number|null}
 */
export function percentile(samples, percentileValue) {
	if (!Array.isArray(samples) || samples.length === 0) return null;
	if (!Number.isFinite(percentileValue) || percentileValue < 0 || percentileValue > 1) {
		throw new Error('percentile must be between 0 and 1');
	}
	const sorted = [...samples].sort((left, right) => left - right);
	const position = (sorted.length - 1) * percentileValue;
	const lower = Math.floor(position);
	const upper = Math.ceil(position);
	if (lower === upper) return sorted[lower];
	const weight = position - lower;
	return sorted[lower] * (1 - weight) + sorted[upper] * weight;
}

/**
 * @param {number[]} samples
 * @returns {{
 *   count:number,
 *   min:number|null,
 *   mean:number|null,
 *   p50:number|null,
 *   p95:number|null,
 *   p99:number|null,
 *   max:number|null,
 *   unit:string
 * }}
 */
export function latencySummary(samples) {
	const values = (samples ?? []).filter(
		(value) => typeof value === 'number' && Number.isFinite(value) && value >= 0
	);
	if (values.length === 0) {
		return { count: 0, min: null, mean: null, p50: null, p95: null, p99: null, max: null, unit: 'ms' };
	}
	const total = values.reduce((sum, value) => sum + value, 0);
	return {
		count: values.length,
		min: Math.min(...values),
		mean: total / values.length,
		p50: percentile(values, 0.5),
		p95: percentile(values, 0.95),
		p99: percentile(values, 0.99),
		max: Math.max(...values),
		unit: 'ms'
	};
}

/**
 * Round a measured value for display only. Returns null for unknown input.
 * @param {number|null|undefined} value
 * @param {number} [digits]
 * @returns {number|null}
 */
export function roundOrNull(value, digits = 2) {
	if (typeof value !== 'number' || !Number.isFinite(value)) return null;
	const factor = 10 ** digits;
	return Math.round(value * factor) / factor;
}

/**
 * @param {unknown} value
 * @returns {value is number}
 */
function isKnownNumber(value) {
	return typeof value === 'number' && Number.isFinite(value) && value >= 0;
}

/**
 * @param {Record<string, unknown>} object
 * @param {string} path
 * @returns {unknown}
 */
function readPath(object, path) {
	return path.split('.').reduce((value, key) => {
		if (value && typeof value === 'object' && key in value) {
			return value[key];
		}
		return undefined;
	}, object);
}

/**
 * @param {Record<string, unknown>} object
 * @param {string} path
 * @returns {boolean}
 */
function hasPath(object, path) {
	const value = readPath(object, path);
	return value !== undefined && value !== null;
}

/**
 * Compute a cost report from observed usage and operator-supplied prices.
 *
 * No free-tier credit is assumed. Missing usage or prices make a total
 * `not_computable`; this function never substitutes zero or an invented rate.
 *
 * @param {{
 *   baseline: object,
 *   candidate: object,
 *   prices: object
 * }} input
 * @returns {object}
 */
export function computeCostReport({ baseline, candidate, prices }) {
	if (!baseline || typeof baseline !== 'object') throw new Error('baseline metrics are required');
	if (!candidate || typeof candidate !== 'object') throw new Error('candidate metrics are required');
	if (!prices || typeof prices !== 'object') throw new Error('price inputs are required');

	const currency = typeof prices.currency === 'string' ? prices.currency : null;
	if (!currency) {
		throw new Error('price inputs must declare a currency');
	}

	const baselineResult = computeSideCost(baseline, prices);
	const candidateResult = computeSideCost(candidate, prices);

	const comparable =
		typeof baseline.workloadFingerprint === 'string' &&
		baseline.workloadFingerprint.length > 0 &&
		baseline.workloadFingerprint === candidate.workloadFingerprint &&
		baseline.students === candidate.students &&
		Math.abs(
			Number(baseline.measuredDurationSeconds) - Number(candidate.measuredDurationSeconds)
		) <= 1;

	return {
		version: BENCH_VERSION,
		generatedAt: new Date().toISOString(),
		currency,
		priceSource: typeof prices.source === 'string' ? prices.source : 'operator-supplied (unverified)',
		comparable,
		comparisonNotes: comparable
			? [
					'metrics declare the same workload fingerprint, student count and measurement duration',
					'comparison is arithmetic on provider metrics, not a performance verdict'
				]
			: [
					'metrics are not comparable: workload fingerprint, student count or duration differs',
					'do not subtract totals until both sides ran the identical scheduled workload'
				],
		baseline: baselineResult,
		candidate: candidateResult,
		difference:
			comparable && baselineResult.totalCost !== null && candidateResult.totalCost !== null
				? {
						candidateMinusBaseline: candidateResult.totalCost - baselineResult.totalCost,
						percentOfBaseline:
							baselineResult.totalCost === 0
								? null
								: ((candidateResult.totalCost - baselineResult.totalCost) /
										baselineResult.totalCost) *
									100
					}
				: null,
		limits: [
			'prices are supplied by the operator; this repository does not encode provider price lists',
			'no free-tier credits, discounts, taxes or committed-use discounts are applied',
			'usage must be measured for the same run window and workload on both targets',
			'Cloud Run request-based billing, database operation accounting and egress are provider-specific',
			'values are projected from the measured window, not a bill'
		]
	};
}

/**
 * @param {object} metrics
 * @param {object} prices
 * @returns {object}
 */
function computeSideCost(metrics, prices) {
	const provider = metrics.provider;
	if (provider !== 'firestore' && provider !== 'turso') {
		throw new Error('provider must be "firestore" or "turso"');
	}

	const lineItems = [];
	const missing = [];
	const add = (label, usagePath, pricePath) => {
		const knownUsage = hasPath(metrics, usagePath);
		const knownPrice = hasPath(prices, pricePath);
		const usageValue = knownUsage ? readPath(metrics, usagePath) : null;
		const priceValue = knownPrice ? readPath(prices, pricePath) : null;
		const validUsage = knownUsage && isKnownNumber(usageValue);
		const validPrice = knownPrice && isKnownNumber(priceValue);
		if (!validUsage) missing.push(`metrics.${usagePath}`);
		if (!validPrice) missing.push(`prices.${pricePath}`);
		const cost =
			validUsage && validPrice && isKnownNumber(usageValue * priceValue)
				? usageValue * priceValue
				: null;
		lineItems.push({
			label,
			usage: validUsage ? usageValue : null,
			usageUnit: unitForUsage(usagePath),
			unitPrice: validPrice ? priceValue : null,
			priceUnit: `USD per ${unitForUsage(usagePath)}`,
			cost
		});
	};

	add('Cloud Run vCPU', 'cloudRun.vcpuSeconds', 'cloudRun.vcpuSecondUsd');
	add('Cloud Run memory', 'cloudRun.gibSeconds', 'cloudRun.gibSecondUsd');
	add('Cloud Run requests', 'cloudRun.requests', 'cloudRun.requestUsd');
	add('Cloud Run egress', 'cloudRun.egressGiB', 'cloudRun.egressGiB');

	if (provider === 'firestore') {
		add('Firestore document reads', 'database.reads', 'firestore.documentReadUsd');
		add('Firestore document writes', 'database.writes', 'firestore.documentWriteUsd');
		add('Firestore document deletes', 'database.deletes', 'firestore.documentDeleteUsd');
		add('Firestore storage', 'database.storageGiBMonths', 'firestore.storageGiBMonthUsd');
		add('Firestore egress', 'database.egressGiB', 'firestore.egressGiB');
	} else {
		add('Turso rows read', 'database.rowsRead', 'turso.rowsReadUsd');
		add('Turso rows written', 'database.rowsWritten', 'turso.rowsWrittenUsd');
		add('Turso storage', 'database.storageGiBMonths', 'turso.storageGiBMonthUsd');
		add('Turso egress', 'database.egressGiB', 'turso.egressGiB');
	}

	const knownCosts = lineItems.map((item) => item.cost);
	const totalCost = knownCosts.every((cost) => cost !== null)
		? knownCosts.reduce((sum, cost) => sum + cost, 0)
		: null;
	const students = typeof metrics.students === 'number' ? metrics.students : null;
	const measuredDurationSeconds =
		typeof metrics.measuredDurationSeconds === 'number'
			? metrics.measuredDurationSeconds
			: null;
	const perStudentHour =
		totalCost !== null &&
		Number.isFinite(students) &&
		students > 0 &&
		Number.isFinite(measuredDurationSeconds) &&
		measuredDurationSeconds > 0
			? totalCost / (students * (measuredDurationSeconds / 3600))
			: null;

	return {
		label: typeof metrics.label === 'string' ? metrics.label : provider,
		provider,
		students: Number.isFinite(students) ? students : null,
		measuredDurationSeconds: Number.isFinite(measuredDurationSeconds)
			? measuredDurationSeconds
			: null,
		workloadFingerprint:
			typeof metrics.workloadFingerprint === 'string' ? metrics.workloadFingerprint : null,
		lineItems: lineItems.map((item) => ({
			...item,
			cost: roundOrNull(item.cost, 9)
		})),
		totalCost: roundOrNull(totalCost, 9),
		perStudentHour: roundOrNull(perStudentHour, 9),
		missingInputs: [...new Set(missing)],
		status: totalCost === null ? 'not_computable' : 'computed'
	};
}

/**
 * @param {string} usagePath
 * @returns {string}
 */
function unitForUsage(usagePath) {
	if (usagePath.endsWith('vcpuSeconds')) return 'vCPU-second';
	if (usagePath.endsWith('gibSeconds')) return 'GiB-second';
	if (usagePath.endsWith('requests')) return 'request';
	if (usagePath.endsWith('egressGiB')) return 'GiB';
	if (usagePath.endsWith('storageGiBMonths')) return 'GiB-month';
	if (usagePath.endsWith('rowsRead') || usagePath.endsWith('rowsWritten')) return 'row';
	if (usagePath.endsWith('reads') || usagePath.endsWith('writes')) return 'document';
	if (usagePath.endsWith('deletes')) return 'document';
	return 'unit';
}

/**
 * Candidate and baseline metric templates. Every field is null because no
 * provider measurement has been supplied. Operators replace nulls with
 * observed values before using `bench-cost.mjs`.
 * @param {'firestore'|'turso'} provider
 * @param {string} label
 * @param {object} [overrides]
 * @returns {object}
 */
export function metricsTemplate(provider, label, overrides = {}) {
	if (provider !== 'firestore' && provider !== 'turso') {
		throw new Error('provider must be "firestore" or "turso"');
	}
	const database =
		provider === 'firestore'
			? {
					reads: null,
					writes: null,
					deletes: null,
					storageGiBMonths: null,
					egressGiB: null
				}
			: {
					rowsRead: null,
					rowsWritten: null,
					storageGiBMonths: null,
					egressGiB: null
				};
	return {
		provider,
		label,
		runId: null,
		students: null,
		measuredDurationSeconds: null,
		workloadFingerprint: null,
		cloudRun: {
			vcpuSeconds: null,
			gibSeconds: null,
			requests: null,
			egressGiB: null,
			peakInstances: null,
			billedInstanceSeconds: null
		},
		database,
		notes: [],
		...overrides
	};
}

/**
 * @param {object} [overrides]
 * @returns {object}
 */
export function priceTemplate(overrides = {}) {
	return {
		currency: 'USD',
		asOf: null,
		source: null,
		cloudRun: {
			vcpuSecondUsd: null,
			gibSecondUsd: null,
			requestUsd: null,
			egressGiB: null
		},
		firestore: {
			documentReadUsd: null,
			documentWriteUsd: null,
			documentDeleteUsd: null,
			storageGiBMonthUsd: null,
			egressGiB: null
		},
		turso: {
			rowsReadUsd: null,
			rowsWrittenUsd: null,
			storageGiBMonthUsd: null,
			egressGiB: null
		},
		...overrides
	};
}

/**
 * @param {number} seconds
 * @returns {string}
 */
export function describeSeconds(seconds) {
	const whole = Math.max(0, Math.round(seconds));
	const minutes = Math.floor(whole / 60);
	const remainder = whole % 60;
	return `${minutes}m ${String(remainder).padStart(2, '0')}s`;
}
