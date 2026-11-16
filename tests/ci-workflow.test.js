import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const root = new URL('../', import.meta.url);
/** @param {string} path */
const read = (path) => readFileSync(new URL(path, root), 'utf8');

test('CI runs checks only and never deploys or uses cloud credentials', () => {
	const workflow = read('.github/workflows/ci.yml');

	assert.match(workflow, /^on:\s*$/m);
	assert.match(workflow, /^\s{2}push:\s*$/m);
	assert.match(workflow, /^\s{4}branches:\s*\[master\]\s*$/m);
	assert.match(workflow, /^\s{2}pull_request:\s*$/m);
	assert.match(workflow, /^permissions:\s*\n\s{2}contents:\s*read\s*$/m);

	for (const forbidden of [
		'pull_request_target',
		'permissions: write-all',
		'secrets.',
		'docker build',
		'docker run',
		'gcloud ',
		'firebase deploy',
		'wrangler ',
		'google-github-actions',
		'aws-actions',
		'azure/login',
		'cloudbuild',
		'workload_identity_provider',
		'deploy-production',
		'oven-sh/setup-bun'
	]) {
		assert.equal(
			workflow.includes(forbidden),
			false,
			`workflow must not contain ${forbidden}`
		);
	}
});

test('CI covers frontend, migrations, Rust, and local E2E checks', () => {
	const workflow = read('.github/workflows/ci.yml');

	for (const job of ['frontend:', 'migrations:', 'rust:', 'e2e:']) {
		assert.match(workflow, new RegExp(`^\\s{2}${job}`, 'm'), `missing ${job} job`);
	}

	for (const step of [
		'npm ci',
		'npm test',
		'npm run check',
		'npm run build',
		'cargo fmt --all --check',
		'cargo clippy --locked --all-targets --features test-local -- -D warnings',
		'cargo test --locked --features test-local',
		'cargo test --locked --features test-local --test migrations',
		'node tests/e2e/run-local.mjs --skip-build'
	]) {
		assert.ok(workflow.includes(step), `missing CI step: ${step}`);
	}

	assert.ok(workflow.includes('bash backend/migrations/tests/schema_test.sh'));
	assert.ok(workflow.includes('sudo apt-get install -y sqlite3 libclang-dev'));
	assert.ok(workflow.includes('sudo apt-get install -y libclang-dev'));
	assert.ok(workflow.includes('npx playwright install --with-deps chromium'));
	assert.equal(workflow.includes('test:e2e\n'), false, 'use the isolated local E2E runner');
});

test('CI uses the committed Rust toolchain and Node major versions', () => {
	const workflow = read('.github/workflows/ci.yml');
	const toolchain = read('backend/rust-toolchain.toml');
	const channel = /channel\s*=\s*"([^"]+)"/.exec(toolchain)?.[1];

	assert.ok(channel, 'backend/rust-toolchain.toml must pin a channel');
	assert.ok(
		workflow.includes(`toolchain: ${channel}`),
		`CI must install the pinned Rust ${channel} toolchain`
	);
	assert.match(workflow, /node-version:\s*22\b/);
});
