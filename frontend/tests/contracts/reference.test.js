/**
 * Reference contract harness for the legacy SvelteKit + file-store backend.
 *
 * The harness starts an isolated copy of the built legacy service with a
 * temporary JSON data directory, synthetic accounts and synthetic exams. It
 * never reads `.env`, Firebase settings, Turso settings or production data.
 *
 * Fixtures intentionally contain only synthetic identities, PINs and URLs.
 * Each fixture records `{method,path,request,role,status,response,headers}`.
 */

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '../..');
const FIXTURE_DIR = path.join(HERE, 'fixtures');

const SYNTHETIC = {
	TEACHER_USERNAME: 'contract-guru',
	TEACHER_PASSWORD: 'ContractGuru!23',
	SUPERADMIN_USERNAME: 'contract-admin',
	SUPERADMIN_PASSWORD: 'ContractAdmin!23',
	EXIT_PIN: '90210',
	SESSION_SECRET: 'contract-fixture-session-secret-not-for-any-deployment',
	GOOGLE_FORM_URL: 'https://docs.google.com/forms/d/e/CONTRACT_SYNTHETIC/viewform',
	DEFAULT_EXAM_PIN: '1357'
};

/** @param {string} name */
function fixture(name) {
	return JSON.parse(fs.readFileSync(path.join(FIXTURE_DIR, name), 'utf8'));
}

/** @returns {Promise<number>} */
function freePort() {
	return new Promise((resolve, reject) => {
		const server = net.createServer();
		server.unref();
		server.on('error', reject);
		server.listen(0, '127.0.0.1', () => {
			const address = server.address();
			const port = typeof address === 'object' && address ? address.port : 0;
			server.close(() => resolve(port));
		});
	});
}

/** @param {string} file */
function ensureBuild() {
	if (fs.existsSync(path.join(ROOT, 'build', 'index.js')) && !process.env.CONTRACT_BUILD) return;
	const result = spawnSync('npm', ['run', 'build'], {
		cwd: ROOT,
		stdio: 'inherit',
		env: {
			PATH: process.env.PATH,
			HOME: process.env.HOME,
			TMPDIR: process.env.TMPDIR,
			NODE_ENV: 'production'
		}
	});
	assert.equal(result.status, 0, 'legacy `npm run build` must succeed for the contract harness');
}

/**
 * A minimal environment prevents accidentally inheriting production secrets.
 * @param {string} dataDir
 * @param {number} port
 */
function serverEnv(dataDir, port) {
	return {
		PATH: process.env.PATH ?? '/usr/local/bin:/usr/bin:/bin',
		HOME: process.env.HOME ?? '',
		TMPDIR: process.env.TMPDIR ?? os.tmpdir(),
		LANG: 'C.UTF-8',
		NODE_ENV: 'test',
		COOKIE_SECURE: 'false',
		HOST: '127.0.0.1',
		PORT: String(port),
		DATA_DRIVER: 'file',
		DATA_DIR: dataDir,
		...SYNTHETIC
	};
}

/** @param {number} port */
async function waitForServer(port) {
	const deadline = Date.now() + 20_000;
	let last = '';
	while (Date.now() < deadline) {
		try {
			const response = await fetch(`http://127.0.0.1:${port}/api/exams`, {
				signal: AbortSignal.timeout(1000)
			});
			if (response.ok) return;
			last = `status ${response.status}`;
		} catch (error) {
			last = error instanceof Error ? error.message : String(error);
		}
		await new Promise((resolve) => setTimeout(resolve, 100));
	}
	throw new Error(`legacy service did not become ready: ${last}`);
}

class Service {
	/**
	 * @param {string} dataDir
	 */
	constructor(dataDir) {
		this.dataDir = dataDir;
		/** @type {import('node:child_process').ChildProcess | null} */
		this.child = null;
		this.port = 0;
		this.log = '';
	}

	async start() {
		this.port = await freePort();
		this.log = '';
		const child = spawn(process.execPath, ['build'], {
			cwd: ROOT,
			env: serverEnv(this.dataDir, this.port),
			stdio: ['ignore', 'pipe', 'pipe']
		});
		this.child = child;
		for (const stream of [child.stdout, child.stderr]) {
			stream?.on('data', (chunk) => {
				this.log += chunk.toString();
				if (this.log.length > 200_000) this.log = this.log.slice(-100_000);
			});
		}
		await waitForServer(this.port);
	}

	async stop() {
		const child = this.child;
		if (!child || child.exitCode !== null) return;
		const exited = new Promise((resolve) => child.once('exit', resolve));
		child.kill('SIGTERM');
		await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 5000))]);
		if (child.exitCode === null) child.kill('SIGKILL');
		this.child = null;
	}

	/**
	 * Patch the isolated file store and restart so the service reloads it.
	 * @param {Record<string, any>} patch
	 */
	async restartWithStorePatch(patch) {
		await this.stop();
		const storeFile = path.join(this.dataDir, 'store.json');
		const store = JSON.parse(fs.readFileSync(storeFile, 'utf8'));
		for (const operation of patch.attempts ?? []) {
			const attempt = store.attempts.find(
				(/** @type {any} */ item) => item.id === operation.id
			);
			assert.ok(attempt, `fixture patch target attempt ${operation.id} must exist`);
			if (typeof operation.deadlineOffsetMs === 'number') {
				attempt.deadline = Date.now() + operation.deadlineOffsetMs;
			}
			if (operation.status) attempt.status = operation.status;
			if (operation.unlockCode) attempt.unlockCode = operation.unlockCode;
		}
		fs.writeFileSync(storeFile, JSON.stringify(store, null, 2));
		await this.start();
	}

	/** @param {string} url @param {RequestInit} init */
	async fetch(url, init) {
		try {
			return await fetch(`http://127.0.0.1:${this.port}${url}`, {
				...init,
				redirect: 'manual',
				signal: AbortSignal.timeout(10_000)
			});
		} catch (error) {
			throw new Error(
				`request failed for ${init.method ?? 'GET'} ${url}: ${
					error instanceof Error ? error.message : String(error)
				}\nservice log:\n${this.log.slice(-4000)}`
			);
		}
	}
}

/**
 * Resolve `{{name}}` placeholders. A whole-string placeholder preserves the
 * captured value type; embedded placeholders are stringified.
 * @param {any} value
 * @param {Record<string, any>} vars
 * @returns {any}
 */
function interpolate(value, vars) {
	if (typeof value === 'string') {
		const exact = /^\{\{([A-Za-z0-9_]+)\}\}$/.exec(value);
		if (exact) {
			assert.ok(exact[1] in vars, `missing fixture variable ${exact[1]}`);
			return vars[exact[1]];
		}
		return value.replace(/\{\{([A-Za-z0-9_]+)\}\}/g, (_, name) => {
			assert.ok(name in vars, `missing fixture variable ${name}`);
			return String(vars[name]);
		});
	}
	if (Array.isArray(value)) return value.map((item) => interpolate(item, vars));
	if (value && typeof value === 'object') {
		/** @type {Record<string, any>} */
		const output = {};
		for (const [key, item] of Object.entries(value)) output[key] = interpolate(item, vars);
		return output;
	}
	return value;
}

/** @param {string} text @param {string} pattern */
function headerMatches(text, pattern) {
	const contains = /^\{\{contains:(.*)\}\}$/.exec(pattern);
	if (contains) return text.includes(contains[1]);
	const regex = /^\{\{regex:(.*)\}\}$/.exec(pattern);
	if (regex) return new RegExp(regex[1]).test(text);
	if (pattern === '{{present}}') return text.length > 0;
	return text === pattern;
}

/**
 * @param {any} actual
 * @param {any} expected
 * @param {string} location
 * @param {Record<string, any>} [vars]
 */
function assertShape(actual, expected, location, vars = {}) {
	if (expected === '{{anyString}}') {
		assert.equal(typeof actual, 'string', `${location} must be a string`);
		assert.ok(actual.length > 0, `${location} must not be empty`);
		return;
	}
	if (expected === '{{anyNumber}}') {
		assert.equal(typeof actual, 'number', `${location} must be a number`);
		assert.ok(Number.isFinite(actual), `${location} must be finite`);
		return;
	}
	if (expected === '{{unixMs}}') {
		assert.equal(typeof actual, 'number', `${location} must be unix milliseconds`);
		assert.ok(Number.isInteger(actual) && actual > 1_000_000_000_000, `${location} must be unix ms`);
		return;
	}
	if (expected === '{{isoDate}}') {
		assert.match(String(actual), /^\d{4}-\d{2}-\d{2}$/, `${location} must be YYYY-MM-DD`);
		return;
	}
	if (expected === '{{isoTimestamp}}') {
		assert.ok(
			Number.isFinite(Date.parse(String(actual))),
			`${location} must be an ISO timestamp`
		);
		return;
	}
	if (expected === '{{pin}}') {
		assert.match(String(actual), /^\d{4,6}$/, `${location} must be a 4-6 digit PIN`);
		return;
	}
	if (expected === '{{unlockCode}}') {
		assert.match(String(actual), /^\d{6}$/, `${location} must be a six-digit code`);
		return;
	}
	if (expected === '{{any}}') return;
	if (typeof expected === 'string') {
		const regex = /^\{\{regex:(.*)\}\}$/.exec(expected);
		if (regex) {
			assert.match(String(actual), new RegExp(regex[1]), `${location} must match ${regex[1]}`);
			return;
		}
		const contains = /^\{\{contains:(.*)\}\}$/.exec(expected);
		if (contains) {
			assert.ok(
				String(actual).includes(contains[1]),
				`${location} must contain ${contains[1]}`
			);
			return;
		}
		const variable = /^\{\{([A-Za-z0-9_]+)\}\}$/.exec(expected);
		if (variable && variable[1] in vars) {
			assert.deepEqual(actual, vars[variable[1]], `${location} must equal fixture variable ${variable[1]}`);
			return;
		}
	}

	if (expected && typeof expected === 'object' && !Array.isArray(expected)) {
		if ('$arrayOf' in expected) {
			assert.ok(Array.isArray(actual), `${location} must be an array`);
			for (const [index, item] of actual.entries()) {
				assertShape(item, expected.$arrayOf, `${location}.${index}`, vars);
			}
			return;
		}
		if ('$arrayContaining' in expected) {
			assert.ok(Array.isArray(actual), `${location} must be an array`);
			for (const [index, template] of expected.$arrayContaining.entries()) {
				/** @type {unknown} */
				let lastError = null;
				const found = actual.some((item) => {
					try {
						assertShape(item, template, `${location}[${index}]`, vars);
						return true;
					} catch (error) {
						lastError = error;
						return false;
					}
				});
				assert.ok(
					found,
					`${location} must contain a matching item at template index ${index}: ${
						lastError instanceof Error ? lastError.message : 'no match'
					}`
				);
			}
			return;
		}
		assert.ok(actual && typeof actual === 'object', `${location} must be an object`);
		for (const [key, value] of Object.entries(expected)) {
			assert.ok(
				Object.prototype.hasOwnProperty.call(actual, key),
				`${location}.${key} must be present`
			);
			assertShape(actual[key], value, `${location}.${key}`, vars);
		}
		return;
	}

	if (Array.isArray(expected)) {
		assert.ok(Array.isArray(actual), `${location} must be an array`);
		assert.equal(actual.length, expected.length, `${location} length must match`);
		for (const [index, item] of expected.entries()) {
			assertShape(actual[index], item, `${location}.${index}`, vars);
		}
		return;
	}

	assert.deepEqual(actual, expected, `${location} must equal the fixture value`);
}

/** @param {any} body @param {string} dotted */
function assertAbsent(body, dotted) {
	const segments = [];
	for (const part of dotted.split('.')) {
		const array = /^(.*)\[\]$/.exec(part);
		if (array) {
			segments.push(array[1], '[]');
		} else {
			segments.push(/^\d+$/.test(part) ? Number(part) : part);
		}
	}

	/** @param {any} current @param {number} index */
	const walk = (current, index) => {
		if (index >= segments.length) {
			assert.fail(`expected ${dotted} to be absent`);
		}
		const segment = segments[index];
		if (segment === '[]') {
			assert.ok(Array.isArray(current), `${dotted} must traverse an array`);
			for (const item of current) walk(item, index + 1);
			return;
		}
		assert.ok(
			current !== null && typeof current === 'object',
			`${dotted} must traverse an object`
		);
		if (!Object.prototype.hasOwnProperty.call(current, segment)) return;
		walk(current[segment], index + 1);
	};
	walk(body, 0);
}

/** @param {any} body @param {string} dotted */
function capturePath(body, dotted) {
	let current = body;
	for (const part of dotted.split('.')) {
		const key = /^\d+$/.test(part) ? Number(part) : part;
		assert.ok(
			current !== null && current !== undefined && key in Object(current),
			`capture path ${dotted} is missing`
		);
		current = current[key];
	}
	return current;
}

/**
 * Decode the SvelteKit `__data.json` devalue payload used by page loads.
 * @param {any} payload
 */
function decodeData(payload) {
	const node = payload?.nodes?.at(-1);
	if (!node || node.type !== 'data') return payload;
	return decodeNode(node);
}

/** @param {any} node */
function decodeNode(node) {
	if (!node || node.type !== 'data') return null;
	const data = node.data;
	/** @param {number} index */
	function decodeIndex(index) {
		if (index === -1) return undefined;
		if (index === -2) return -0;
		if (index === -3) return NaN;
		if (index === -4) return Infinity;
		if (index === -5) return -Infinity;
		return decodeRaw(data[index]);
	}
	/** @param {any} value */
	function decodeRaw(value) {
		if (Array.isArray(value)) return value.map((item) => decodeIndex(Number(item)));
		if (value && typeof value === 'object') {
			/** @type {Record<string, any>} */
			const output = {};
			for (const [key, item] of Object.entries(value)) output[key] = decodeIndex(Number(item));
			return output;
		}
		return value;
	}
	return decodeIndex(0);
}

/**
 * @param {Service & { port: number }} service
 * @param {Record<string, any>} fixtureSpec
 */
async function runFixture(service, fixtureSpec) {
	/** @type {Record<string, any>} */
	const vars = {};
	/** @type {Record<string, string>} */
	const cookies = {};

	/** @param {'teacher' | 'superadmin'} role */
	async function login(role) {
		const username =
			role === 'teacher' ? SYNTHETIC.TEACHER_USERNAME : SYNTHETIC.SUPERADMIN_USERNAME;
		const password =
			role === 'teacher' ? SYNTHETIC.TEACHER_PASSWORD : SYNTHETIC.SUPERADMIN_PASSWORD;
		const response = await service.fetch('/api/login', {
			method: 'POST',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({ username, password })
		});
		assert.equal(response.status, 200, `automatic ${role} login must succeed`);
		const setCookie = response.headers.get('set-cookie') ?? '';
		const match = /(__session=[^;]+)/.exec(setCookie);
		assert.ok(match, `automatic ${role} login must set __session`);
		cookies[role] = match[1];
	}

	for (const contractCase of fixtureSpec.cases) {
		const times = Number(contractCase.times ?? 1);
		let response;
		for (let attempt = 0; attempt < times; attempt += 1) {
			if (contractCase.beforeRestart) {
				await service.restartWithStorePatch({
					attempts: interpolate(contractCase.beforeRestart.attempts ?? [], vars).map(
						(/** @type {any} */ item) => ({ ...item, id: item.id })
					)
				});
			}

			const role = contractCase.role ?? 'public';
			let cookie = '';
			if (role === 'teacher' || role === 'superadmin') {
				if (!cookies[role]) await login(role);
				cookie = cookies[role];
			}

			const mutating = !['GET', 'HEAD'].includes(String(contractCase.method).toUpperCase());
			const requestBody =
				contractCase.rawBody !== undefined
					? contractCase.rawBody
					: contractCase.request === undefined
						? mutating
							? ''
							: undefined
						: JSON.stringify(interpolate(contractCase.request, vars));

			response = await service.fetch(interpolate(contractCase.path, vars), {
				method: contractCase.method,
				headers: {
					...(requestBody !== undefined ? { 'content-type': 'application/json' } : {}),
					...(cookie ? { cookie } : {}),
					...interpolate(contractCase.requestHeaders ?? {}, vars)
				},
				body: requestBody
			});
		}

		assert.ok(response, `${contractCase.id} must produce a response`);
		const status = contractCase.status;
		assert.equal(
			response.status,
			status,
			`${contractCase.id}: unexpected status ${response.status} ${response.statusText}`
		);

		for (const [name, pattern] of Object.entries(contractCase.headers ?? {})) {
			const actual = response.headers.get(name);
			assert.ok(actual !== null, `${contractCase.id}: header ${name} must be present`);
			assert.ok(
				headerMatches(actual, String(pattern)),
				`${contractCase.id}: header ${name}=${actual} must match ${pattern}`
			);
		}

		const text = await response.text();
		let body = null;
		if (text) {
			try {
				body = JSON.parse(text);
			} catch {
				body = text;
			}
		}
		if (contractCase.decodeData) body = decodeData(body);
		if (contractCase.decodeNodes) {
			body = Array.isArray(body?.nodes) ? body.nodes.map((node) => decodeNode(node)) : body;
		}

		if (contractCase.response !== undefined) {
			assertShape(body, contractCase.response, `${contractCase.id} response`, vars);
		}
		for (const dotted of contractCase.absent ?? []) assertAbsent(body, dotted);
		for (const [name, dotted] of Object.entries(contractCase.capture ?? {})) {
			vars[name] = capturePath(body, dotted);
		}
		for (const [name, header] of Object.entries(contractCase.captureHeader ?? {})) {
			const value = response.headers.get(header);
			assert.ok(value !== null, `${contractCase.id}: capture header ${header} is missing`);
			vars[name] = value;
		}
		if (contractCase.captureCookie) {
			const setCookie = response.headers.get('set-cookie') ?? '';
			const match = /(__session=[^;]+)/.exec(setCookie);
			assert.ok(match, `${contractCase.id}: expected a session cookie`);
			cookies[contractCase.captureCookie] = match[1];
		}
		if (contractCase.clearCookie) delete cookies[contractCase.clearCookie];

		if (contractCase.note) {
			vars.__lastNote = contractCase.note;
		}
	}

	return { vars, cookies };
}

ensureBuild();

const fixtureNames = fs
	.readdirSync(FIXTURE_DIR)
	.filter((name) => name.endsWith('.json'))
	.sort();

for (const name of fixtureNames) {
	const spec = fixture(name);
	test(`legacy contract: ${spec.name}`, async () => {
		const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'examshield-contract-'));
		const service = new Service(dataDir);
		try {
			await service.start();
			await runFixture(service, spec);
		} finally {
			await service.stop();
			fs.rmSync(dataDir, { recursive: true, force: true });
		}
	});
}
