import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import test from 'node:test';

const root = new URL('../', import.meta.url);
/** @param {string} path */
const read = (path) => readFileSync(new URL(path, root), 'utf8');

test('SvelteKit builds as a client-rendered SPA with an index.html fallback', () => {
	const vite = read('vite.config.js');
	assert.match(vite, /from '@sveltejs\/adapter-static'/);
	assert.match(vite, /fallback:\s*'index\.html'/);
	assert.doesNotMatch(vite, /adapter-node/);

	const layout = read('src/routes/+layout.js');
	assert.match(layout, /export const ssr = false;/);

	const pkg = JSON.parse(read('package.json'));
	assert.ok(pkg.devDependencies['@sveltejs/adapter-static']);
	assert.equal(pkg.devDependencies['@sveltejs/adapter-node'], undefined);
	assert.match(pkg.scripts.build, /check-static-build/);
});

test('SvelteKit 3 config is not placed in the removed svelte.config.js file', () => {
	// SvelteKit 3 errors when this legacy file exists.
	assert.equal(existsSync(new URL('svelte.config.js', root)), false);
});

test('static build guard rejects server output and secret leakage', () => {
	const check = read('check-static-build.js');
	assert.match(check, /build\/index\.html SPA fallback/);
	assert.match(check, /legacy adapter-node output/);
	assert.match(check, /server-only module marker/);
	assert.match(check, /live secret value/);
});
