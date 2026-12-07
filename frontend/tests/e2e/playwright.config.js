import { defineConfig, devices } from '@playwright/test';
import { DEFAULT_E2E_PORT } from './env.js';

// The E2E suite runs against the real Rust API and the built static SPA.
// `webServer` starts an isolated temporary SQLite database for this run.
const port = Number(process.env.E2E_PORT || DEFAULT_E2E_PORT);
const baseURL = process.env.E2E_BASE_URL || `http://127.0.0.1:${port}`;
const externallyManaged = Boolean(process.env.E2E_BASE_URL);

export default defineConfig({
	testDir: '.',
	testMatch: '**/*.spec.js',
	fullyParallel: false,
	forbidOnly: Boolean(process.env.CI),
	retries: process.env.CI ? 1 : 0,
	workers: 1,
	reporter: process.env.CI ? 'github' : 'list',
	timeout: 90_000,
	expect: { timeout: 15_000 },
	outputDir: '../../test-results/e2e',
	use: {
		baseURL,
		trace: 'retain-on-failure',
		screenshot: 'only-on-failure',
		video: 'off',
		// The test stack is loopback-only; no external services are involved.
		ignoreHTTPSErrors: false
	},
	projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
	webServer: externallyManaged
		? undefined
		: {
				// Playwright runs webServer commands from this config directory.
				command: 'node server-process.mjs',
				url: `${baseURL}/health/ready`,
				reuseExistingServer: false,
				timeout: 600_000,
				// Give the launcher time to terminate cargo and remove the
				// temporary database before Playwright hard-kills it.
				gracefulShutdown: { signal: 'SIGTERM', timeout: 10_000 },
				stdout: 'pipe',
				stderr: 'pipe'
			}
});
