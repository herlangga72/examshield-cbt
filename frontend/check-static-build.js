#!/usr/bin/env node
/**
 * Validate the adapter-static SPA output before it can be packaged behind the
 * Rust service.
 *
 * The build must be a pure client bundle: an `index.html` fallback plus hashed
 * browser assets. Legacy SvelteKit server routes are served by Rust, so any
 * adapter-node server output or bundled server module is a hard failure rather
 * than something silently ignored.
 */
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';

const BUILD_DIR = resolve(process.argv[2] ?? 'build');
const failures = [];

/** @param {string} message */
function fail(message) {
	failures.push(message);
}

if (!existsSync(BUILD_DIR) || !statSync(BUILD_DIR).isDirectory()) {
	fail(`build directory not found: ${BUILD_DIR}`);
} else {
	const index = join(BUILD_DIR, 'index.html');
	if (!existsSync(index)) {
		fail('missing build/index.html SPA fallback');
	} else {
		const html = readFileSync(index, 'utf8');
		if (!html.includes('/_app/immutable/')) {
			fail('build/index.html does not reference any /_app/immutable asset');
		}
		if (!html.includes('sveltekit')) {
			fail('build/index.html does not look like a SvelteKit shell');
		}
	}

	for (const legacy of ['server', 'handler.js', 'index.js', 'prerendered']) {
		if (existsSync(join(BUILD_DIR, legacy))) {
			fail(`legacy adapter-node output found: build/${legacy}`);
		}
	}

	const immutable = join(BUILD_DIR, '_app', 'immutable');
	if (!existsSync(immutable)) {
		fail('missing build/_app/immutable client assets');
	} else if (readdirSync(immutable).length === 0) {
		fail('build/_app/immutable is empty');
	}

	const forbiddenMarkers = ['#lib/server/', '$app/env/private', 'src/lib/server/'];
	const sentinelNames = [
		'SESSION_SECRET',
		'EXIT_PIN',
		'TURSO_AUTH_TOKEN',
		'TURSO_DATABASE_URL',
		'DATABASE_AUTH_TOKEN'
	];
	/** @type {string[]} */
	const sentinelValues = [];
	for (const name of sentinelNames) {
		const value = process.env[name];
		if (typeof value === 'string' && value.length >= 8) sentinelValues.push(value);
	}

	/** @param {string} file */
	function inspect(file) {
		const contents = readFileSync(file, 'utf8');
		const shown = relative(BUILD_DIR, file);
		for (const marker of forbiddenMarkers) {
			if (contents.includes(marker)) {
				fail(`server-only module marker "${marker}" leaked into ${shown}`);
			}
		}
		for (const value of sentinelValues) {
			if (contents.includes(value)) {
				fail(`build output ${shown} contains a live secret value from the environment`);
			}
		}
	}

	/** @param {string} dir */
	function walk(dir) {
		for (const entry of readdirSync(dir, { withFileTypes: true })) {
			const path = join(dir, entry.name);
			if (entry.isDirectory()) walk(path);
			else if (entry.isFile()) inspect(path);
		}
	}

	walk(BUILD_DIR);
}

if (failures.length > 0) {
	console.error('Static SPA build check failed:');
	for (const failure of failures) console.error(`  - ${failure}`);
	process.exit(1);
}

console.log('Static SPA build check passed (index.html fallback, client-only assets, no live secrets).');
