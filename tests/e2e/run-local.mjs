#!/usr/bin/env node
/**
 * Local E2E orchestration for the Rust backend and built static SPA.
 *
 * Usage:
 *   node tests/e2e/run-local.mjs                 # build SPA, start isolated stack, run all specs
 *   node tests/e2e/run-local.mjs --skip-build    # reuse the existing build/
 *   node tests/e2e/run-local.mjs --headed
 *   node tests/e2e/run-local.mjs -- --grep auth  # extra Playwright arguments
 *
 * The orchestration never reads `.env`, never uses remote Turso credentials,
 * and creates a temporary database that Playwright's webServer removes.
 */

import { spawn, spawnSync } from 'node:child_process';
import net from 'node:net';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

import { DEFAULT_E2E_PORT } from './env.js';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const projectRoot = path.resolve(scriptDir, '..', '..');
const buildDir = path.join(projectRoot, 'build');

const rawArgs = process.argv.slice(2);
const separator = rawArgs.indexOf('--');
const ownArgs = separator === -1 ? rawArgs : rawArgs.slice(0, separator);
const passthrough = separator === -1 ? [] : rawArgs.slice(separator + 1);

const skipBuild = ownArgs.includes('--skip-build') || process.env.E2E_SKIP_BUILD === '1';
const headed = ownArgs.includes('--headed');

/** @returns {Promise<number>} */
async function findFreePort() {
	return await new Promise((resolve, reject) => {
		const server = net.createServer();
		server.unref();
		server.on('error', reject);
		server.listen(0, '127.0.0.1', () => {
			const address = server.address();
			const port = typeof address === 'object' && address ? address.port : DEFAULT_E2E_PORT;
			server.close(() => resolve(port));
		});
	});
}

function run(command, args, options = {}) {
	return spawnSync(command, args, {
		cwd: projectRoot,
		stdio: 'inherit',
		env: process.env,
		...options
	});
}

if (!skipBuild) {
	console.log('[e2e] building the static SPA with npm run build');
	const build = run('npm', ['run', 'build']);
	if (build.status !== 0) {
		console.error('[e2e] static build failed; E2E suite not started');
		process.exit(build.status ?? 1);
	}
} else if (!process.env.E2E_BASE_URL) {
	// The server process performs the real check; this gives an earlier error.
	const fs = await import('node:fs');
	if (!fs.existsSync(path.join(buildDir, 'index.html'))) {
		console.error('[e2e] --skip-build requested but build/index.html is missing');
		process.exit(1);
	}
}

const port = process.env.E2E_PORT ? Number(process.env.E2E_PORT) : await findFreePort();
const playwrightBin = path.join(
	projectRoot,
	'node_modules',
	'.bin',
	process.platform === 'win32' ? 'playwright.cmd' : 'playwright'
);

const args = ['test', '--config', path.join(scriptDir, 'playwright.config.js')];
if (headed) args.push('--headed');
args.push(...passthrough);

console.log(`[e2e] running Playwright against loopback port ${port}`);
const child = spawn(playwrightBin, args, {
	cwd: projectRoot,
	stdio: 'inherit',
	env: { ...process.env, E2E_PORT: String(port) }
});

for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
	process.on(signal, () => {
		try {
			child.kill(signal);
		} catch {
			// Already gone.
		}
	});
}

child.on('error', (error) => {
	console.error(`[e2e] failed to start Playwright: ${error.message}`);
	process.exit(1);
});

child.on('exit', (code, signal) => {
	if (signal) {
		console.error(`[e2e] Playwright terminated by ${signal}`);
		process.exit(1);
	}
	process.exit(code ?? 1);
});
