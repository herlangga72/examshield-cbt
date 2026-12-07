import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { access, mkdtemp, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import test from 'node:test';

import { APPLY_CONFIRMATION } from '../../../scripts/migrate-firestore/lib/constants.mjs';
import { parseArgs } from '../../../scripts/migrate-firestore/migrate.mjs';
import { FIXTURE_PATH, account } from './helpers.mjs';

const exec = promisify(execFile);
const CLI = fileURLToPath(new URL('../../../scripts/migrate-firestore/migrate.mjs', import.meta.url));
const MIGRATIONS = fileURLToPath(new URL('../../../backend/migrations', import.meta.url));

/** @param {string[]} args */
async function run(args) {
	try {
		const result = await exec(process.execPath, [CLI, ...args], { encoding: 'utf8' });
		return { code: 0, ...result };
	} catch (error) {
		return {
			code: typeof error.code === 'number' ? error.code : 1,
			stdout: String(error.stdout ?? ''),
			stderr: String(error.stderr ?? '')
		};
	}
}

test('--help documents dry-run and guarded apply', async () => {
	const result = await run(['--help']);
	assert.equal(result.code, 0);
	assert.match(result.stdout, /dry-run/i);
	assert.match(result.stdout, /--apply/);
	assert.match(result.stdout, new RegExp(APPLY_CONFIRMATION));
});

test('unknown arguments fail with a usage exit code', async () => {
	const result = await run(['--input', FIXTURE_PATH, '--nonsense']);
	assert.equal(result.code, 2);
	assert.match(result.stderr, /Unknown argument/);
});

test('dry-run prints a redacted summary and exits zero', async () => {
	const result = await run(['--input', FIXTURE_PATH]);
	assert.equal(result.code, 0);
	assert.match(result.stdout, /Rows planned: accounts=3/);
	assert.match(result.stdout, /Errors: 0/);
	assert.equal(result.stdout.includes('$argon2'), false);
});

test('--json emits the redacted report', async () => {
	const result = await run(['--input', FIXTURE_PATH, '--json']);
	assert.equal(result.code, 0);
	const report = JSON.parse(result.stdout);
	assert.equal(report.canApply, true);
	assert.equal(report.target.accounts, 3);
	assert.equal(JSON.stringify(report).includes('$argon2'), false);
});

test('guarded apply creates only the requested new local file', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-cli-'));
	try {
		const target = join(directory, 'apply.db');
		const result = await run([
			'--input',
			FIXTURE_PATH,
			'--apply',
			'--target',
			target,
			'--confirm',
			APPLY_CONFIRMATION,
			'--migrations',
			MIGRATIONS
		]);
		assert.equal(result.code, 0, result.stderr);
		assert.match(result.stdout, /Verified counts: accounts=3/);
		await access(target);
	} finally {
		await rm(directory, { recursive: true, force: true });
	}
});

test('apply without the confirmation phrase is rejected before writing', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-cli-'));
	try {
		const target = join(directory, 'apply.db');
		const result = await run(['--input', FIXTURE_PATH, '--apply', '--target', target]);
		assert.equal(result.code, 2);
		await assert.rejects(() => access(target), /ENOENT/);
	} finally {
		await rm(directory, { recursive: true, force: true });
	}
});

test('apply refuses remote targets', async () => {
	const result = await run([
		'--input',
		FIXTURE_PATH,
		'--apply',
		'--target',
		'libsql://synthetic.turso.io',
		'--confirm',
		APPLY_CONFIRMATION
	]);
	assert.notEqual(result.code, 0);
	assert.match(result.stderr, /refuses URLs/);
});

test('a plan with validation errors exits nonzero and writes no SQL', async () => {
	const directory = await mkdtemp(join(tmpdir(), 'examshield-cli-'));
	try {
		const badPath = join(directory, 'bad.json');
		const input = {
			collections: {
				accounts: [account({ role: 'invalid' })],
				exams: [],
				attempts: [],
				logs: []
			}
		};
		await (await import('node:fs/promises')).writeFile(badPath, JSON.stringify(input));
		const result = await run(['--input', badPath, '--sql-out', join(directory, 'bundle')]);
		assert.equal(result.code, 1);
		assert.match(result.stdout, /BLOCKED/);
		await assert.rejects(() => access(join(directory, 'bundle', 'data.sql')), /ENOENT/);
	} finally {
		await rm(directory, { recursive: true, force: true });
	}
});

test('parseArgs rejects missing option values', () => {
	assert.throws(() => parseArgs(['--input']), /Missing value/);
});

test('the migration tooling contains no environment, network, or Firebase access', async () => {
	const root = fileURLToPath(new URL('../../../scripts/migrate-firestore', import.meta.url));
	const files = await walk(root);
	const contents = await Promise.all(files.map((file) => readFile(file, 'utf8')));
	const combined = contents.join('\n');
	assert.equal(combined.includes('process.env'), false);
	assert.equal(combined.includes('fetch('), false);
	assert.equal(combined.includes('firebase-admin'), false);
	assert.equal(combined.includes('node:http'), false);
	assert.equal(combined.includes('node:https'), false);
	assert.equal(combined.includes('dotenv'), false);
});

/** @param {string} directory @returns {Promise<string[]>} */
async function walk(directory) {
	const entries = await readdir(directory, { withFileTypes: true });
	const files = [];
	for (const entry of entries) {
		const path = join(directory, entry.name);
		if (entry.isDirectory()) files.push(...(await walk(path)));
		else if (entry.name.endsWith('.mjs')) files.push(path);
	}
	return files;
}
