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
- External browser requests are stubbed: the Font Awesome CDN is answered with
  an empty stylesheet and the synthetic form URL is served from loopback.
- The runner refuses to use remote credentials. Do not set `E2E_BASE_URL`
  unless you intentionally point the suite at another local/staging target.

## Coverage

| Spec | Flow |
|---|---|
| `auth.spec.js` | protected-route redirect with local `next`, invalid login, login/session/logout revocation, anonymous monitoring API |
| `workflow.spec.js` | teacher creates an exam through the UI, teacher projection keeps PIN, public projection omits PIN/URL, student wrong PIN then unlock, heartbeat response + `Server-Timing`, teacher monitoring shows the active session |

## Known backend gaps (not changed here)

The current Rust router does not mount `GET /api/teacher/exams` or
`GET /api/teacher/settings`, although the static SPA loads them. Exam creation
still succeeds through `POST /api/exams`; the UI's post-save list stays empty
because its follow-up read returns 404. The workflow spec therefore verifies
the created exam through the authenticated `/api/exams` boundary and keeps the
UI assertion to the save notice. These are read-endpoint integration gaps for
the router owner, not failures of the E2E harness.
