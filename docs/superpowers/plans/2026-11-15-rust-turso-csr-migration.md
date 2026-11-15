# Rust, Turso, and SvelteKit CSR Migration Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. The coordinator verifies each implementation directly.

**Goal:** Replace the Bun/Firestore server with a native Rust API and empty Singapore Turso database, while retaining the existing SvelteKit UI as a same-origin client-rendered application.

**Architecture:** One Cloud Run image serves the SvelteKit SPA and the Rust API, with remote Turso as the only production database. A separate staging service and synthetic datasets are used until all behavior, security, concurrency, performance and cost gates pass. Existing Firestore data is not imported.

**Tech stack:** Rust stable with pinned `rust-toolchain.toml`, Axum/Tokio, serde, tracing, an experimentally verified Turso-compatible Rust client, SvelteKit 3 with adapter-static, existing Playwright suite, Docker, Cloud Run, Firebase Hosting and Secret Manager.

## Global constraints

- Governing spec: `docs/superpowers/specs/2026-11-15-rust-turso-csr-design.md`. Read it fully before each phase.
- Empty production Turso database, no copying Firestore accounts or records, no known default credentials, provision one initial superadmin through an explicit operation.
- Existing production deployment/data must not be changed during development, benchmarking, or staging. Production cutover requires separate explicit authorization.
- Preserve student, teacher and superadmin API contracts, role enforcement, Argon2id security, server deadlines, Jakarta dates, and 12-hour `__session` semantics. Sessions from the old system do not carry over.
- Student foreground polling: 8 s ±20%. Teacher monitoring and dashboard: 30 s ±20%. No hard delivery SLA under network failure.
- Cloud Run Jakarta, Turso Singapore, 20-user pilot and 150-user peak. Measure costs without free-tier credits.
- Do not add Wasm or a local production database. Do not expose credentials in logs, Docker contexts, API output or client bundles.
- Each coding task follows red → green → refactor, checks existing behavior, commits only owned files, and retains test evidence. Do not use real student information in fixtures.
- The target's SDK, transaction semantics, and the shared rate-limit mechanism are explicit compatibility/security gates. If a gate fails, stop and return a design decision instead of silently downgrading correctness.

## Work decomposition and ownership

| Phase | Primary files | Independently verifiable output |
|---|---|---|
| A. Compatibility harness | `tests/contracts/**`, `e2e/**`, `docs/contracts/**` | Current backend fixtures and behavior inventory |
| B. Rust/Turso foundation | `backend/Cargo.toml`, `backend/src/**`, `backend/migrations/**`, `backend/tests/**` | Private health service and verified isolated storage |
| C. Auth and accounts | `backend/src/auth/**`, `backend/src/accounts/**` | Login, revocation, role/CSRF/rate tests |
| D. Exams and attempts | `backend/src/exams/**`, `backend/src/attempts/**`, `backend/src/audit/**` | Equivalent endpoint and concurrency behavior |
| E. Monitoring/settings | `backend/src/teacher/**`, `backend/src/settings/**`, `backend/src/webhook/**` | Complete teacher/read APIs, stable pagination |
| F. CSR frontend | `vite.config.js`, `package.json`, `src/routes/**`, `src/lib/api/**`, `src/lib/polling.js` | Static frontend against Rust, old server removed from production path |
| G. Delivery and performance | `Dockerfile`, `cloudbuild.yaml`, `.github/**`, `scripts/**`, `docs/deploy/**` | Reproducible private staging image and measured report |
| H. Cutover | `docs/deploy/cutover.md` | Explicitly approved one-window cutover and tested recovery |

Phases A→B→C→D→E→F→G→H are integration gates. Contract fixture work and UI design review can run in parallel with the Turso spike; avoid simultaneous edits to the same files. Do not execute H during planning or testing.

## Phase A: Capture a trustworthy behavioral baseline

### Task A1: Existing API and page-load contracts

**Files:** Create `docs/contracts/api-inventory.md`, `tests/contracts/fixtures/*.json`, `tests/contracts/reference.test.js`. Inspect `src/routes/api/**/+server.js`, `src/routes/**/+*.server.js`, `src/lib/server/{auth,attempts,accounts,store,teacher-dashboard}.js`, and `src/lib/api/client.js`.

**Interfaces:** Fixtures record `{method,path,request,role,status,response,headers}` with stable placeholders for IDs and time. A fixture is synthetic and may not contain secrets, real NISNs, or production data.

- [ ] Inventory all methods, request validations, permissions, JSON shapes and errors from every route listed in spec §4, including list sorting, caps, status transitions and body limits. Capture existing page-load shapes and `__session` attributes.
- [ ] Add fixture cases for login success/failure/disabled user, public exams without PIN/URL leakage, student unlock/wrong PIN/wrong device, heartbeat before and at deadline, every teacher mutation, settings and admin permissions. Include malformed JSON, 401/403/404/409/429, `Retry-After`, and `Server-Timing`.
- [ ] Run the original backend with its isolated file store, issue the fixture requests, and assert shape/status/headers. Example expected stable field assertion: `assert.equal(body.ok, true); assert.equal(typeof body.serverNow, 'number'); assert.equal('pin' in body.exam, false);`. Use fixed injected clocks where possible; normalize volatile IDs/timestamps rather than snapshot secrets.
- [ ] Run `npm test`, `npm run check`, and `node --test tests/contracts/reference.test.js` against the old service. Capture any discrepancies as documented compatibility decisions, not unreviewed behavior changes. Commit fixture and inventory changes.

### Task A2: Workload and polling baseline

**Files:** Create `docs/contracts/workload.md`; inspect `src/lib/polling.js`, `src/lib/exam-policy.js`, `e2e/student-flow.spec.js`.

- [ ] Document actual 5/15/60 s current intervals, jitter, retry cap, current server-authoritative timer, 20/150-user scenarios, and accepted new 8 s/30 s policy. Record that the 60 s hidden dashboard period is currently capped at 30 s.
- [ ] Document reproducible synthetic fixture: 150 students with unique NISNs, one teacher, one scheduled exam, fixed date and duration, no real form submissions, randomized starts, one violation/extension/finish flow and a reconnect. Specify equal workload settings for baseline and candidate.
- [ ] Validate assumptions against the source and existing tests. Commit only the documentation.

## Phase B: Runtime, storage, and deployment safety

### Task B1: Rust health service and static-routing shell

**Files:** Create `backend/Cargo.toml`, `backend/Cargo.lock`, `backend/rust-toolchain.toml`, `backend/src/{main,lib,config,error,router}.rs`, `backend/tests/health.rs`.

**Interfaces:** `GET /health/live` returns 200 without a database. `GET /health/ready` returns 503 until schema and Turso connectivity are verified. `GET /api/nonexistent` returns JSON 404. `/` and direct non-API navigation serve the SPA document once integrated.

- [ ] Write `backend/tests/health.rs` using an in-process router and assert `/health/live` is 200, unknown `/api/unknown` is 404 JSON, and readiness is 503 when the database is unavailable.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test health`; confirm failure before code exists.
- [ ] Implement a minimal Axum/Tokio server listening on `$PORT` or 8080, bounded request body, timeout, sanitized errors, and the route precedence above. Keep secrets in a redacting configuration type. Add path traversal and missing-static-asset tests; do not serve `index.html` for `/api/*`.
- [ ] Run `cargo fmt --manifest-path backend/Cargo.toml --check`, `cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings`, and `cargo test --manifest-path backend/Cargo.toml`; require zero failures. Commit.

### Task B2: Turso Rust client and transaction compatibility spike

**Files:** Create `backend/src/storage/{mod,turso}.rs`, `backend/tests/turso_compat.rs`, `docs/contracts/turso-spike.md`. Do not commit `.env` or test tokens.

**Interfaces:** A `Store` repository owns a reusable remote client; it exposes parameterized indexed reads, writes and an atomic conditional transaction. Client choice must connect to the user's actual `turso://…aws-ap-southeast-1.turso.io` endpoint without translating credentials into logs.

- [ ] Create a uniquely named test table in the already-designated Turso test database. In an explicitly opted-in `#[ignore]` remote test, assert: parameterized insert/read, rollback removes an inserted row, duplicate primary key is rejected, simultaneous conditional writers do not both win, and a failed write does not yield a partial commit. Use a finally/cleanup guard to delete only the uniquely named test table. Never target the production database.
- [ ] Choose the SDK and pinned versions only after the actual test proves the endpoint, TLS, portable container build and transaction behavior. Verify retry semantics, connection lifecycle and concurrent-writer failures with the provider's primary documentation. If its transaction API cannot preserve invariants, stop and report, do not fall back to unprotected read-then-write.
- [ ] Run ordinary `cargo test --manifest-path backend/Cargo.toml` with no remote credentials. Separately run `cargo test --manifest-path backend/Cargo.toml --test turso_compat -- --ignored` only with the test URL/token in the environment. Document timings, client version, test-region and cleanup evidence without printing secrets.
- [ ] Run fmt/clippy/test and commit adapter and spike report. Do not introduce a production Firestore fallback.

### Task B3: Schema, indexes, bootstrap and migration runner

**Files:** Create `backend/migrations/0001_initial.sql`, `backend/src/storage/migrate.rs`, `backend/src/bin/bootstrap.rs`, `backend/tests/migrations.rs`, `backend/tests/bootstrap.rs`.

**Interfaces:** `schema_migrations(version, checksum, applied_at)` records executed migrations; `bootstrap` accepts initial admin username plus secret through an environment or Secret Manager-mounted file, not command-line arguments. The startup path checks schema without running migrations on every request.

- [ ] Write migration tests against an isolated local SQL fixture and remote test group: empty database → migrations → second apply remains unchanged; checksum mismatch is rejected; concurrently attempted bootstrap creates exactly one active superadmin, no sample exam, and no known default password.
- [ ] Define accounts, exams, attempts, logs and singleton settings columns from the captured contract. Use SQL constraints/unique indexes and indexes in spec §5. Do not add a uniqueness rule that prevents the explicitly supported expiration/resume transition; prove the at-most-one-live-attempt invariant under racing requests in Task D2.
- [ ] Implement a single explicit migration command with a serialized lock/transaction, checksums, failure rollback, and a separate idempotent Argon2id bootstrap command. Fail closed for missing required secrets or inconsistent schema. Verify output never prints credentials.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test migrations --test bootstrap`, then the remote opt-in transaction suite. Verify the target is the test database before any remote write. Commit.

## Phase C: Identity, authorization and account lifecycle

### Task C1: Login, session, permissions and CSRF

**Files:** Create `backend/src/auth/{mod,cookie,password,guards,rate_limit}.rs`, `backend/tests/{auth,csrf,rate_limit}.rs`; consume `tests/contracts/fixtures`.

**Interfaces:** `POST /api/login`, `POST /api/logout`, `GET /api/session`; `__session` is Secure, HttpOnly, SameSite=Lax, path `/`, max-age 43,200 s. Session payload or server-side representation must support current-account and session-version revocation on every authorized request.

- [ ] Write failing tests for valid and invalid passwords, dummy hash for unknown/inactive accounts, tampered/expired cookie, disabled/deleted account, session version changes, same-origin mutation, foreign-origin mutation, and teacher/superadmin role checks.
- [ ] Implement constant-time cryptographic verification, Argon2id, input validation, secure session storage/signing, origin/CSRF controls, security headers, and cookie deletion. Require test and production secrets with no hard-coded fallback. Never treat the frontend guard as authorization.
- [ ] Implement the existing per-address/user limits as an initial compatible baseline. Before production promotion, add and test a shared limit across at least two service instances, or document a concrete independently reviewed protective alternative. Per-instance in-memory counters alone do not satisfy this gate. Verify NAT/shared IP behavior and trusted proxy handling.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test auth --test csrf --test rate_limit` and golden HTTP contracts. Commit.

### Task C2: Account CRUD and admin invariants

**Files:** Create `backend/src/accounts/{mod,repository,handlers}.rs`, `backend/tests/accounts.rs`.

- [ ] Write tests for normalized unique usernames, create/update/disable/delete, passwords not returned by JSON, superadmin-only access, session invalidation on changes and deletion, and preventing deletion/disable/demotion of the final active superadmin under concurrent requests.
- [ ] Port `/api/admin/accounts` and `/api/admin/accounts/:id` using parameterized queries and transactions. Match existing validation/status/error JSON while storing only password hashes.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test accounts`, remote concurrent-writer tests, and Phase A fixtures. Commit.

## Phase D: Exam operations, student lifecycle and audit

### Task D1: Exams, PIN validation and schedule semantics

**Files:** Create `backend/src/exams/{mod,handlers,repository}.rs`, `backend/tests/exams.rs`, `backend/tests/time.rs`.

- [ ] Write tests for safe public projection without PIN/form URL, teacher-only create/delete/PIN shuffle, PIN failure/rate limits, form URL resolution, malformed dates/times/duration, Jakarta midnight boundaries, leap days, and server time independent of local timezone.
- [ ] Port `/api/exams`, `/api/exams/:id`, and `/shuffle-pin`, plus the PIN and schedule validation components used by `/unlock`; complete the unlock lifecycle in Task D2. Preserve exact response/error fields. Ensure PIN and form URLs only appear in approved teacher/student responses. Verify HTML/JS served to unauthenticated clients contains no credentials.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test exams --test time` and matching golden fixtures. Commit.

### Task D2: Start, resume, heartbeat, expiry and race safety

**Files:** Create `backend/src/attempts/{mod,model,repository,lifecycle,handlers}.rs`, `backend/tests/{attempt_lifecycle,attempt_races}.rs`.

**Interfaces:** `POST /api/exams/:id/unlock`, `POST /api/attempts/:id/{resume,heartbeat,exit}` preserve current device checks and response DTO. Deadlines are Unix milliseconds.

- [ ] Write failing tests for initial start, same-device resume, other-device rejection, duplicate concurrent starts for one NISN, heartbeat exactly at deadline, repeated expiry, finish/reload, and extension racing with expiry. Include same timestamp, two independent database connections and request retry.
- [ ] Implement conditional mutations using atomic transactions and write the state transition plus audit record atomically. Expiry cannot overwrite a concurrently extended deadline; exactly one concurrent start may produce a live session. Preserve `Server-Timing` and error codes. Use a supplied clock in tests and wall clock only at API boundaries.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test attempt_lifecycle --test attempt_races` plus remote tests against the isolated Turso test DB. Repeat race tests at least 100 times and report counts; no dropped/duplicate state transitions allowed. Commit.

### Task D3: Violation, lock, unlock, extension and teacher force-end

**Files:** Create `backend/src/attempts/{violations,teacher}.rs`, `backend/src/audit/{mod,repository}.rs`, `backend/tests/{violations,teacher_actions}.rs`.

- [ ] Write tests for 1.2 s visibility grace, 6 s absence, 3 strikes, 3 s duplicate suppression, 1.5 s resume grace, 200-character reason limit, wrong/rotated unlock codes, concurrent code reuse, teacher unlock, extend expired/active, force-end and role/device denial. Verify every accepted event has exactly one durable audit entry and denied/replayed mutations do not create a misleading duplicate.
- [ ] Port violation, unlock, unlock-code, teacher-unlock, extend and force-end endpoints. Serialize state transition and audit entry together. Use safe retry handling and no local replica for authorization decisions.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test violations --test teacher_actions`, remote transaction tests, and Phase A fixtures. Commit.

## Phase E: Teacher, monitoring, settings and integration

### Task E1: Monitoring and stable cursor

**Files:** Create `backend/src/teacher/{mod,monitoring,cursor}.rs`, `backend/tests/monitoring.rs`.

**Interfaces:** Existing `GET /api/attempts` contract stays compatible; any new cursor field is additive. `GET /api/teacher/monitoring` supplies the previous page-load shape. Cursor key is `(updated_at,id)` with a query-start upper watermark.

- [ ] Write tests with >500 changes, identical timestamps, multiple pages, new rows written during pagination, deleted/finished rows, reconnect, and full initial snapshot. Assert each eligible change appears at least once and watermark advances only after all pages through the captured bound are consumed.
- [ ] Implement paginated indexed reads and client-compatible merge semantics. Bound page size and validate cursors; do not use current query-start-minus-two-seconds watermark when a result is truncated. Prove transactional snapshot/upper-watermark correctness for the chosen Turso client, otherwise block release.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test monitoring` and a hosted test with concurrent writes. Commit.

### Task E2: Dashboard, settings, audit and webhook

**Files:** Create `backend/src/teacher/dashboard.rs`, `backend/src/settings/{mod,handlers}.rs`, `backend/src/webhook.rs`, `backend/tests/{dashboard,settings,webhook}.rs`.

- [ ] Port the assertions in `tests/teacher-dashboard.test.js`: counts, risky attempts, active ordering, missing-exam progress, Jakarta schedule, latest ten activity entries. Add >1,000-row tests proving counts are exact rather than capped.
- [ ] Write tests for teacher vs superadmin settings, missing/global/per-exam form URL, invalid webhook host/port/path, no redirect following, timeout, and webhook failure after audit persistence. Test `/api/logs`, `/api/settings`, `/api/admin/settings`, and new CSR bootstrap/read APIs against fixtures.
- [ ] Implement SQL-backed summary and logs with consistent day boundaries, bounded display rows and exact aggregate counts. Preserve best-effort webhook semantics and do not claim delivery guarantee.
- [ ] Run `cargo test --manifest-path backend/Cargo.toml --test dashboard --test settings --test webhook` and `npm test`. Commit.

## Phase F: SvelteKit as a client-rendered frontend

### Task F1: Static SPA build and safe route fallback

**Files:** Modify `package.json`, lockfiles, `vite.config.js`, `src/routes/+layout.js`, `backend/src/router.rs`; create `e2e/spa-routing.spec.js`.

- [ ] Write browser tests for loading `/`, direct `/teacher/login`, direct `/teacher/monitoring`, refresh, non-existent `/api/*` returning JSON 404, and static asset 404 not returning secret content. Verify the UI does not render protected data before API authorization.
- [ ] Configure compatible adapter-static with fallback `index.html`, set `ssr = false`, and configure the Rust static handler from Task B1. Keep same-origin cookie behavior. Until Task F2 removes server-only imports, validate routing with isolated synthetic static assets rather than requiring the complete app build to succeed.
- [ ] Run Rust routing tests against synthetic assets, covering API 404 and static fallback. Inspect the actual adapter output directory after Task F2 builds the app and configure the container to match, rather than assuming a path.
- [ ] Add browser routing tests and a sentinel-secret asset scan, then run both against the integrated Rust service and production CSR build in Task F2. Commit the independently testable routing changes.

### Task F2: Replace all server loads, polling, redirects and actions

**Files:** Modify all `src/routes/**/+page.server.js`, `src/routes/teacher/+layout.server.js`, corresponding `+page.js`/`+layout.js`, `src/lib/api/client.js`, `src/lib/polling.js`, `src/routes/teacher/**/*.svelte`; create `tests/csr-loads.test.js`, extend `tests/polling.test.js`, `e2e/login.spec.js`, `e2e/student-flow.spec.js`.

- [ ] Write tests for login/logout, role guard, denied/expired session redirect to safe local `next`, admin visibility, student exam and form loading, refresh/reconnect, wrong-device rejection, server clock offset, countdown across timer throttling, teacher action propagation, and offline retry.
- [ ] Move each former server load to the matching same-origin API from spec §4. Keep `$app/navigation` invalidation working with CSR universal loads; ensure no `#lib/server`, `$app/env/private`, or `locals` is bundled. Replace existing API route handlers only after their Rust equivalents pass contracts.
- [ ] Add polling tests: `jitteredDelay(8000,0) === 6400`, midpoint is 8000, upper bound is under 9600; teacher 30 s ±20%; hidden dashboard with no failure is 48–72 s, not capped at 30 s; retries are bounded and do not accelerate hidden polling. Preserve exponential backoff and offline messaging.
- [ ] Run `npm run check`, `npm test`, `npm run build` and `npm run test:e2e` using an isolated Rust/Turso test environment, configuring the Playwright base URL to target the Rust service rather than the legacy dev server. Run the SPA routing tests and scan built assets for sentinel `TURSO_AUTH_TOKEN`, `SESSION_SECRET`, passwords and server modules. All original flows plus direct-link/reload tests must pass. Commit.

## Phase G: Delivery, correctness, and measured performance

### Task G1: Immutable deploy and secret hygiene

**Files:** Modify `Dockerfile`, `.dockerignore`, `cloudbuild.yaml`, `.github/workflows/**` as applicable, `firebase.json` only if required; create `docs/deploy/staging.md`, `scripts/check-client-secrets.mjs`.

- [ ] Write a build smoke check that runs the actual image with a synthetic local test configuration and verifies `/health/live`, `/health/ready` failure when database unavailable, `/api/unknown` JSON 404 and `/teacher/login` SPA fallback. Confirm the frontend assets and Rust binary come from the same image.
- [ ] Use pinned Rust/Node build images and `cargo build --release --locked`, build static Svelte assets, copy only binary, assets and CA roots into runtime. Exclude `.env`, tokens, `.git`, local data and fixture secrets. Configure `PORT`, 1 vCPU, 512 MiB, min 0, staging max 3 and explicit request-based billing; verify actual settings at deployment.
- [ ] Create a private staging Cloud Run service with distinct test Turso token and Secret Manager secret. Give the service account only needed permissions. Keep production service, Firebase Hosting and Firestore unchanged. Document exact cleanup of only staging resources and prohibit secrets in command arguments and logs.
- [ ] Run `cargo fmt`, clippy, cargo test, `npm run check`, `npm test`, `npm run build`, `docker build` and the container smoke check. Scan the image and assets for sentinel credentials. Commit.

### Task G2: Realistic baseline, candidate and cost report

**Files:** Create `scripts/loadtest.mjs`, `docs/performance/rust-turso-2026-11-15.md`, `e2e/performance.spec.js`.

**Interfaces:** `node scripts/loadtest.mjs --base-url <staging-origin> --students <20|150> --duration-seconds 900 --seed 12345` runs synthetic test users against explicitly allowed staging origins only. A `--dry-run` prints workload parameters, not credentials. Authentication secrets are read from a protected environment/file, never command arguments or results. The driver refuses production origins.

- [ ] Add a failing safety test that passes a production origin and expects nonzero exit without sending any request; add a fixture test asserting the intended mix, jitter and duration for the fixed seed.
- [ ] Implement start burst, 8 s ±20% heartbeats, teacher polling 30 s ±20%, extension, violation, finish and controlled reconnect. Use synthetic students only. Run a 15-minute steady state per target/size after warm-up, plus a separate cold-start run; use same dataset, backend sizing and request schedule for both targets. Do not inject failures into production.
- [ ] Record per-route p50/p95/p99, 5xx/timeouts, state correctness, CPU, memory, Cloud Run billable instance seconds/count, Turso or Firestore operations, outbound bytes and cold start. Re-run concurrency settings at least 20, 80 and 150 if supported, identifying request-level concurrency versus student count. Record complete run conditions.
- [ ] Calculate no-free-tier projected cost as `Cloud Run billed vCPU seconds × region rate + GiB-seconds × rate + requests × rate + database operations/storage + network`, using verified prices and observed full-hour rates. Do not invent throughput or assume Firestore and Turso request billing are equivalent. Capture measured results and calculate confidence limits/limitations.
- [ ] Require 0 unexpected 5xx and no lost/duplicated/unauthorized transitions. Present results and ask user to approve explicit p95, budget and promotion thresholds. A faster or cheaper result is not presumed. Commit the harness and report, excluding secrets and real data.

### Task G3: Complete acceptance matrix

**Files:** Create `docs/deploy/acceptance-matrix.md`; extend `e2e/**` and `backend/tests/**`.

- [ ] Map every endpoint and page from spec §4 to at least one role test, success/error contract test, and user workflow. Mark passed only with the actual test command and observed result. Cover CSRF, SQL injection, ID ownership, header/CSP compatibility, concurrent logout/revocation, no leaked credentials, missing assets, and malformed payloads.
- [ ] Run full `cargo fmt --manifest-path backend/Cargo.toml --check`, `cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings`, `cargo test --manifest-path backend/Cargo.toml`, isolated hosted Turso tests, `npm run check`, `npm test`, `npm run build`, and `npm run test:e2e` against the real Rust service and isolated test Turso database.
- [ ] Verify temporary database tables, service, images and credentials are cleaned up by ownership, and record the production deployment remains unchanged. Commit the completed matrix.

## Phase H: Cutover only after explicit approval

### Task H1: Runbook, rehearsal, and stop conditions

**Files:** Create `docs/deploy/cutover.md`, `docs/deploy/rollback.md`.

- [ ] Write and rehearse staging steps: verify no active exams; save the old revision and configuration; create the empty production Turso database and secrets only with owner approval; apply migrations; bootstrap the admin; deploy the immutable Rust+CSR image without serving production traffic; verify full staging flows.
- [ ] Explicitly do not randomly split requests between old Firestore and new empty Turso: users/sessions/attempts would diverge. Use a scheduled maintenance window, verify no active sessions, switch the frontend and API together, and announce that old data/accounts are not copied.
- [ ] Define stop/rollback: before admitting real users return all traffic to the old revision and verify login; after new writes start, block rollback until an operator makes an explicit reconciliation/export decision, because old Firestore has none of the new data. Never delete old Firestore, image, or service without separate permission.
- [ ] Ask the user to approve the final runbook, budget and latency thresholds before production actions. Rehearse exact commands against staging and record output; production execution remains a separately authorized task. Commit the runbooks.

## Plan review and implementation handoff

- Coverage: spec §4 APIs → A1, C1–C2, D1–D3, E1–E2; schema and concurrency → B2–B3, D2–D3; auth/security → C1–C2, E2, F1, G1/G3; CSR and polling → F1–F2; cost/performance → G2; independent databases and rollout → H1.
- External blockers are explicit: actual Turso Rust transaction/client compatibility, production-safe shared rate-limit strategy, and user-agreed measured latency/cost thresholds. None is silently assumed.
- This is an umbrella implementation plan for a large cross-stack migration. Before executing each phase, write a phase-specific detailed task plan from its acceptance criteria and current verified contracts. Do not attempt the entire migration as a single unreviewed change.
