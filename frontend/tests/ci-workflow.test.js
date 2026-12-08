import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const root = new URL('../../', import.meta.url);
/** @param {string} path */
const read = (path) => readFileSync(new URL(path, root), 'utf8');

test('CI/CD keeps least-privilege permissions and deploys only on master via keyless WIF', () => {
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
		'credentials_json',
		'wrangler ',
		'aws-actions',
		'azure/login',
		'deploy-production',
		'oven-sh/setup-bun'
	]) {
		assert.equal(
			workflow.includes(forbidden),
			false,
			`workflow must not contain ${forbidden}`
		);
	}

	assert.match(workflow, /^\s{2}prepare:\s*$/m);
	assert.match(workflow, /^\s{2}deploy:\s*$/m);
	assert.match(workflow, /^\s{4}needs:\s*\[prepare,\s*frontend,\s*migrations,\s*rust,\s*e2e,\s*lint\]\s*$/m);
	assert.match(
		workflow,
		/if:\s*\(github\.event_name == 'push' && github\.ref == 'refs\/heads\/master'\)/
	);
	assert.ok(workflow.includes('google-github-actions/auth@v2'));
	assert.ok(workflow.includes('workload_identity_provider: ${{ vars.GCP_WORKLOAD_IDENTITY_PROVIDER }}'));
	assert.ok(workflow.includes('firebase.production-live-rust.json'));
	assert.ok(workflow.includes('CLOUD_RUN_SERVICE: examshield-rust-candidate'));
});

test('CI covers frontend, migrations, Rust, and local E2E checks', () => {
	const workflow = read('.github/workflows/ci.yml');

	for (const job of ['prepare:', 'frontend:', 'migrations:', 'rust:', 'e2e:', 'lint:']) {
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
		'cargo nextest run --locked --features test-local',
		'--partition count:${{ matrix.shard }}/2',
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

test('CI builds the container image once and deploy reuses it', () => {
	const workflow = read('.github/workflows/ci.yml');

	assert.equal(
		(workflow.match(/docker\/build-push-action@v6/g) || []).length,
		1,
		'the container image must be built in exactly one job'
	);
	assert.match(workflow, /needs\.prepare\.outputs\.image_tag/);
	assert.equal(
		workflow.includes('cargo run --locked --manifest-path backend/Cargo.toml --bin migrate'),
		false,
		'deploy must run migrations from the prepared image instead of recompiling'
	);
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
