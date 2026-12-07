/**
 * Starts the real Rust API + SPA host for Playwright against an isolated
 * temporary local SQLite database.
 *
 * Invoked by `playwright.config.js` as the `webServer` command. It never reads
 * `.env`, never uses Turso credentials, and binds to loopback only. The
 * temporary database directory is removed when Playwright terminates this
 * process.
 */

import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

import { readE2eConfig } from './env.js';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const projectRoot = path.resolve(scriptDir, '..', '..');
const repositoryRoot = path.resolve(projectRoot, '..');
const config = readE2eConfig();

// Playwright may hard-kill the webServer, so a prior run can leave a temp
// directory behind. Names include the owning process id; remove directories
// whose owner is no longer alive, plus legacy directories older than an hour.
const tempPrefix = 'examshield-e2e-';
const staleAfterMs = 60 * 60 * 1000;
for (const entry of fs.readdirSync(os.tmpdir(), { withFileTypes: true })) {
	if (!entry.isDirectory() || !entry.name.startsWith(tempPrefix)) continue;
	const candidate = path.join(os.tmpdir(), entry.name);
	try {
		const owner = /^examshield-e2e-(\d+)-/.exec(entry.name);
		let stale = false;
		if (owner) {
			const pid = Number(owner[1]);
			try {
				process.kill(pid, 0);
				stale = pid === process.pid;
			} catch {
				stale = true;
			}
		} else {
			stale = Date.now() - fs.statSync(candidate).mtimeMs > staleAfterMs;
		}
		if (stale) {
			fs.rmSync(candidate, { recursive: true, force: true });
		}
	} catch {
		// Another process may own or remove it; ignore.
	}
}

const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), `${tempPrefix}${process.pid}-`));
const databasePath = path.join(tempRoot, 'e2e.db');
const staticDir = path.resolve(projectRoot, config.staticDir);

let child = null;
let shuttingDown = false;

/** @param {number} code */
function finish(code) {
	if (shuttingDown) return;
	shuttingDown = true;
	try {
		fs.rmSync(tempRoot, { recursive: true, force: true });
	} catch {
		// Best-effort cleanup; the OS temp directory is isolated per run.
	}
	process.exit(code);
}

function stopChild(signal = 'SIGTERM') {
	if (!child || child.exitCode !== null || child.signalCode !== null) return;
	try {
		child.kill(signal);
	} catch {
		// Already gone.
	}
	if (signal !== 'SIGKILL') {
		setTimeout(() => stopChild('SIGKILL'), 5_000).unref();
	}
}

for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
	process.on(signal, () => {
		// Playwright is waiting for this process; stop cargo immediately so no
		// server survives after the temporary database is removed.
		stopChild('SIGKILL');
		finish(0);
	});
}

if (!fs.existsSync(path.join(staticDir, 'index.html'))) {
	console.error(
		`[e2e] static build missing at ${staticDir}; run "npm run build" before Playwright`
	);
	finish(1);
}

const allowedOrigin = config.baseURL;
const formUrl = `${config.baseURL}/e2e-form`;

const env = {
	...process.env,
	E2E_PORT: String(config.port),
	E2E_DB_PATH: databasePath,
	E2E_STATIC_DIR: staticDir,
	E2E_ALLOWED_ORIGIN: allowedOrigin,
	// Generated per run, never printed, never written to disk in plaintext.
	E2E_SESSION_SECRET: randomBytes(32).toString('hex'),
	E2E_EXIT_PIN: 'E2E-Exit-2468',
	E2E_GOOGLE_FORM_URL: formUrl,
	E2E_TEACHER_USERNAME: config.teacherUsername,
	E2E_TEACHER_PASSWORD: config.teacherPassword,
	E2E_SUPERADMIN_USERNAME: config.superadminUsername,
	E2E_SUPERADMIN_PASSWORD: config.superadminPassword,
	CARGO_TERM_COLOR: 'never',
	// The harness prints one readiness line; keep logs readable.
	RUST_BACKTRACE: '0'
};

console.log(`[e2e] starting Rust API on ${config.baseURL} with isolated database`);
console.log(`[e2e] temporary database directory: ${tempRoot}`);
console.log(`[e2e] static SPA directory: ${staticDir}`);

child = spawn(
	'cargo',
	[
		'test',
		'--manifest-path',
		path.join(repositoryRoot, 'backend', 'Cargo.toml'),
		'--features',
		'test-local',
		'--test',
		'e2e_server',
		'--',
		'--ignored',
		'--nocapture',
		'--test-threads=1'
	],
	{
		cwd: repositoryRoot,
		env,
		stdio: ['ignore', 'pipe', 'pipe']
	}
);

/** @param {Buffer} chunk */
function forward(chunk) {
	const text = chunk.toString();
	for (const line of text.split('\n')) {
		if (line.length > 0) console.log(`[rust] ${line}`);
	}
}

child.stdout.on('data', forward);
child.stderr.on('data', forward);

child.on('error', (error) => {
	console.error(`[e2e] failed to start cargo: ${error.message}`);
	finish(1);
});

child.on('exit', (code, signal) => {
	if (shuttingDown) return;
	console.error(`[e2e] Rust server exited early (code=${code}, signal=${signal})`);
	finish(code && code > 0 ? code : 1);
});
