# Local Rust + static SPA E2E suite

Runs Playwright against the **real Rust API router** and the **built static
SvelteKit SPA** (`build/`). Each run uses a new temporary local SQLite/libSQL
database and two synthetic accounts. It never reads `.env`, never uses Turso,
never contacts a deployed service, and binds only to `127.0.0.1`.

## Run

```sh
# Build the SPA, start the isolated Rust server, run all specs.
node tests/e2e/run-local.mjs

# Reuse an existing build.
node tests/e2e/run-local.mjs --skip-build

# Extra Playwright arguments after `--`.
node tests/e2e/run-local.mjs --skip-build -- --grep "student unlock"

# Alternatively, if build/ is already current, Playwright starts the server:
npx playwright test --config tests/e2e/playwright.config.js
```

Prerequisites: `cargo` (the `backend/rust-toolchain.toml` toolchain), Node, and
the Playwright Chromium build already installed in the local cache. No
`package.json` script is added; the orchestration runs the local Playwright
binary directly.

## Isolation and safety

- `server-process.mjs` creates `examshield-e2e-<pid>-*` under the OS temp
  directory, applies the committed migrations, verifies the schema, seeds a
  teacher and superadmin, then serves the combined Axum router.
- Session secret and synthetic credentials are generated/test-only and are not
  printed. The temporary database is removed on graceful shutdown; stale
  directories from hard-killed runs are removed by the next start.
- External browser requests are blocked. The Font Awesome CDN is answered with
  an empty stylesheet and the synthetic form URL is served from loopback; any
  other non-loopback HTTP(S) request is aborted by the context route guard.
- The runner refuses to use remote credentials. Do not set `E2E_BASE_URL`
  unless you intentionally point the suite at another local/staging target.

## Coverage

| Spec | Flow |
|---|---|
| `auth.spec.js` | protected-route redirect with local `next`, invalid login, login/session/logout revocation, anonymous monitoring API |
| `workflow.spec.js` | teacher creates an exam through the UI, the teacher list refreshes with the new row, public projection omits PIN/URL, student wrong PIN then unlock, heartbeat response + `Server-Timing`, teacher monitoring shows the active session |
| `teacher-pages.spec.js` | settings page policy and empty-webhook save, live dashboard counts and activity, violations table for a synthetic violation, anonymous admin login plus superadmin bootstrap accounts and Turso driver |
