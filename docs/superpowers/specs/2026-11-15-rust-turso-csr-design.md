# Rust backend, Turso, and SvelteKit CSR migration specification

Date: 2026-11-15
Status: architecture approved; implementation and deployment require separate approval.

## 1. Goal and non-goals

Replace the current Bun/SvelteKit server and Firestore/file persistence with a native Rust HTTP service backed exclusively by a new, empty Turso database in Singapore. Keep the existing SvelteKit UI, render it client-side, and preserve the student, teacher, and superadmin workflows. Target a 20-student pilot and 150 concurrent students at full use. Measure cost without free-tier credits.

No Firestore accounts, exams, attempts, settings, or logs will be copied. Existing deployment and data remain unchanged until explicit cutover approval. Existing users must be provisioned anew. Do not use WebAssembly, direct browser-to-Turso access, a local file database in production, or a second public API origin. No promise of lower cost or latency is made until measured.

## 2. Current baseline and scope

- Application entry points: `src/routes/+page.svelte`, `src/routes/teacher/**`, `src/routes/admin/**`. Existing server routes are in `src/routes/api/**`; page loads are in `+page.server.js` and the teacher guard is `src/routes/teacher/+layout.server.js`.
- Current hosting: `firebase.json` proxies all paths to Cloud Run `examshield`, `asia-southeast2`. Build currently uses `vite.config.js`, `@sveltejs/adapter-node`, `Dockerfile`, and `cloudbuild.yaml`; Cloud Run config requests 1 vCPU, 512 MiB, min 0 and max 3. Verify live configuration before changing it.
- Current teacher cookie is `__session`, HttpOnly, SameSite=Lax, Secure in production, 12-hour max age. Firebase Hosting forwards `__session`. Server resolves account state and session version on each authenticated request.
- Current polling is 5 s student foreground, 5 s teacher monitoring foreground, and 15 s teacher dashboard foreground. The desired new defaults are 8 s student, with ±20% jitter (6.4–9.6 s), and 30 s teacher monitoring and dashboard, with ±20% jitter (24–36 s). Background periods must be slower; the present 30 s backoff cap accidentally clamps the 60 s dashboard hidden interval. See §7.
- Prior Jakarta test used one 1-vCPU/512-MiB Cloud Run instance, missing-record reads and different protocols. Singapore Turso p50/p95 in milliseconds: 18.6/21.5 for 1 concurrent query, 26.4/78.0 for 20, 165.5/756.7 for 150. Firestore: 11.6/25.4, 37.9/46.0, 294.6/384.3. This is not an endpoint or cost benchmark. All tests passed, but it does not establish that Turso is cheaper or faster.

## 3. Architecture and deployment boundaries

Browser → Firebase Hosting same-origin rewrite → one Rust Cloud Run service → remote Singapore Turso. Rust serves versioned frontend assets and SPA fallback on non-API GET/HEAD routes. `/api/*`, `/health/live`, and `/health/ready` must be matched before static fallback; unknown APIs return JSON 404, not HTML. Asset paths are resolved within the static root and must not permit traversal. No CDN caching of authenticated API responses.

SvelteKit uses `@sveltejs/adapter-static`, a fallback document, `ssr = false`, and browser-executed universal loads or explicit fetches to same-origin Rust APIs. Do not reference server-only code, private environment values, or Turso credentials from client bundles. Existing `+page.server.js`, `+layout.server.js`, `hooks.server.js`, and `src/routes/api/**` are replaced by browser-safe loads and Rust routes, not silently ignored. Login guard is a UI convenience only; Rust enforces authorization on every protected endpoint. Reloading and direct navigation to `/teacher/monitoring` and other nested routes must work.

Keep the CSR assets and Rust binary in a single immutable image/revision. Keep `firebase.json` proxying to Cloud Run initially. This avoids cross-origin cookies/CORS and avoids independent frontend/backend version mismatches. Revisit CDN hosting only after measuring it and designing atomic asset/revision rollout.

## 4. Rust service and API contract

Implement an asynchronous Rust service with an HTTP framework such as Axum, Tokio runtime, explicit request/body limits, JSON serde types, structured sanitized logs, and `tracing`. Pin toolchain and lockfile. The storage adapter is isolated behind a repository interface and uses a documented Turso-compatible Rust client or its HTTPS protocol, selected only after proving compatibility with the actual Singapore endpoint, transactions, Bun-free deployment, and TLS in the chosen container. An SDK benchmark must use the exact client/configuration shipped, not a different raw HTTP experiment.

Preserve method, path, JSON key spelling, timestamp units/formats, authorization, error status and `{message, code?}` shapes consumed by `src/lib/api/client.js`; preserve `Retry-After` on 429 and `Server-Timing` on heartbeat and monitoring. Capture current behavior in synthetic golden contract fixtures before porting. The API inventory is:

| Methods | Path | Access/behavior |
|---|---|---|
| POST | `/api/login`, `/api/logout` | public login with limit; logout clears cookie |
| GET, POST | `/api/exams` | public safe list; teacher creates |
| DELETE | `/api/exams/:id` | teacher deletes |
| POST | `/api/exams/:id/shuffle-pin` | teacher rotates PIN |
| POST | `/api/exams/:id/unlock` | student PIN check, start/resume, return permitted form URL |
| GET | `/api/attempts` | teacher monitoring full/delta |
| POST | `/api/attempts/:id/heartbeat` | student device-owned status, expiration |
| POST | `/api/attempts/:id/resume`, `/exit`, `/violations`, `/unlock` | student/device-owned mutations |
| POST | `/api/attempts/:id/extend`, `/force-end`, `/teacher-unlock`, `/unlock-code` | teacher-authorized mutations |
| GET | `/api/logs` | teacher audit list |
| GET, POST | `/api/settings` | teacher webhook settings |
| GET, POST | `/api/admin/settings` | superadmin form settings |
| GET, POST | `/api/admin/accounts` | superadmin list/create |
| PATCH, DELETE | `/api/admin/accounts/:id` | superadmin update/delete |

Add authenticated read endpoints for CSR data formerly produced only by page loads: `GET /api/session` returns `{user: object|null}`; `GET /api/teacher/dashboard` returns `{dashboard,serverNow,today}`; `GET /api/teacher/monitoring` returns `{active,serverNow}`; `GET /api/teacher/exams` returns `{exams,today}`; `GET /api/teacher/violations` returns `{logs,logLimit,truncated}`; `GET /api/teacher/settings` returns `{settings,policy}`; `GET /api/admin/bootstrap` returns `{user,accounts,settings,database}` for superadmin and the same restricted null/empty response policy as existing admin load for others. Student home consumes `GET /api/exams`. Define and test exact fields against current server-load output before implementation.

## 5. Data, schema, transactions, and initialization

Use explicit indexed SQL migrations tracked in `schema_migrations`, with UTC ISO timestamps for persisted created/updated/ended values and integer Unix milliseconds for deadlines. Tables: `accounts` (unique normalized username, Argon2id hash, role, active, session_version, timestamps); `exams` (subject, Jakarta date/time, duration, PIN and URL policy); `attempts` (unique id, exam id, student identity, device id, state, deadline, counters, unlock fields, timestamps); `logs` (append-only id, attempt id, kind, reason, student/exam snapshot and timestamps); `settings` (singleton global form URL, webhook URL, timestamps). Add indexes for username, attempt ID, NISN/current state, status/deadline, `(updated_at,id)`, and log `(created_at,id)`. Store required snapshot fields so deleted exams do not erase audit context.

Start with a clean database, not a Firestore export. Provision exactly one initial superadmin through a one-time, authenticated deployment initialization command using Secret Manager, Argon2id and an idempotent transaction. Never create a known default password, sample exam, or write credentials to logs or frontend. Require an explicit provisioning path to create teacher accounts. Migration execution must be one-shot or transactionally serialized across instances; do not race migrations on request startup. Validate migration checksums and schema version; reject startup on mismatch.

State-changing operations must atomically validate latest state and commit mutation plus the corresponding local audit record. Enforce at most one eligible unfinished attempt per NISN atomically, including simultaneous start/resume on different instances. Honor device ownership, expiration, extension versus expiration races, duplicate violation windows, unlock code rotation/consumption, and finished-state immutability. Use transactions or conditional updates and retry only safe idempotent operations. Do not use eventual local replicas for authorization, deadline, lock, or account-revocation decisions. Prove the chosen Turso client's transaction semantics using the actual hosted service under concurrent writers before adopting it.

## 6. Authentication, privacy, and safety

- Preserve roles and endpoint permissions: public, device-bound student, teacher, superadmin. Validate authorization in Rust even if CSR hides links. Preserve 12-hour `__session` cookie behavior and revocation by account active/session version; old Firestore sessions are not valid after clean cutover and require login.
- Use Argon2id for passwords, timing-safe PIN and signature checks, and dummy-hash verification for unknown/inactive users. Use fresh production secrets; no development fallbacks. Preserve secure cookie attributes, origin/CSRF protections for state-changing cookie-authenticated requests, and security headers/CSP including allowed Google Forms hosts.
- Existing rate limits are per-instance only. Reproduce their thresholds initially, explicitly document multi-instance weakness, and block production cutover until a shared enforcement mechanism for login and PIN attempts is selected and tested, or a separately reviewed mitigation is approved. Trust forwarded IP headers only from configured trusted infrastructure.
- Avoid logging passwords, PINs, cookies, session signatures, attempt bearer identifiers, student names/NISNs, form URLs, Turso token or raw database responses. Redact error messages. Do not put secrets in image layers, URLs, CLI output, source, git, or client bundles. Inject Turso URL/token and session/bootstrap secrets through Secret Manager.
- Preserve webhook Google Apps Script HTTPS host/path allowlist, reject ports and redirect following, bound request duration. Persist audit logs before best-effort delivery. A background in-memory task is not guaranteed to run after response under request-based Cloud Run. Do not claim guaranteed delivery; a durable outbox/worker is a separately scoped feature if required.

## 7. Time, polling, monitoring, and UX

Keep server-authoritative deadline checks and time in milliseconds; Jakarta school-day logic uses Asia/Jakarta regardless of host timezone. Preserve proctoring constants in `src/lib/exam-policy.js`: 3 strikes to lock, 1.2 s visibility grace, 6 s long absence, 1.5 s resume grace, 3 s duplicate window, 200-character reason bound. Test reload, clock skew, expiration, extension, lock/unlock and teacher force-end.

Student foreground heartbeat uses 8,000 ms ±20% jitter. Teacher monitoring and dashboard foreground use 30,000 ms ±20% jitter. Hidden student/teacher monitoring uses at least 30,000 ms, hidden dashboard 60,000 ms; normal hidden intervals are not clamped by retry-backoff cap. A failed request uses bounded exponential backoff and explicit offline/retry UI. Interventions usually reach foreground students on their next successful heartbeat (6.4–9.6 s scheduled plus network/processing delay); no hard delivery SLA during faults. Countdown stays server-authoritative.

Replace unsafe `updatedAt` watermark logic with stable keyset pagination `(updated_at,id)`, a bounded upper watermark captured at query start, and page draining before advancing. Cover equal timestamps, concurrent writes, more than 500 changes, reconnect, and initial snapshot pagination. Dashboard counts must be exact for the defined Jakarta day and must not silently count only capped rows. If snapshots cannot be made consistent with the selected Turso API, expose the limitation and block cutover instead of inventing data.

## 8. Reliability, performance, cost, and acceptance

Use isolated Turso staging data and a private staging Cloud Run service. Run the current Bun+Firestore baseline and Rust+Turso under matching 20 and 150 active students with 8 s jitter, teacher polling at 30 s, exam-start bursts, heartbeat, 1–2 teacher views, extensions, violations, finishes and intermittent network failures. Compare warm/cold p50/p95/p99 end-to-end request latency, error rate, per-instance CPU/memory, instance count, billable vCPU/GiB-seconds, database operations, outbound bytes, cold start and measured full-hour extrapolation. Measure no-credit cost for both Cloud Run and database, not just request fees. Keep workload duration, region, resource settings, dataset, concurrency and retry policy identical. Include a concurrency sweep and avoid generating traffic against real students or production records.

Release gates: all documented API/role/contract, unit, integration, race, security, browser and offline recovery tests pass; no lost, duplicated or unauthorized exam mutations in concurrency tests; 0 unexpected 5xx under test; no secret leaks. Record baseline and candidate metrics and an explicit cost decision. The user must approve final latency, cost and rollout criteria after measured results. Rust or Turso are not assumed faster.

## 9. Cutover and rollback

Create separate staging services and Turso test data. No production writes or data migration during implementation. Provision a separate empty production Turso database and initial administrator only after approval. Since old and new databases are independent, **never split real exam traffic randomly between old and new revisions** and do not treat a traffic rollback as data rollback. Use a scheduled maintenance window with no active exams, announce fresh-start semantics, save the old service revision/config, verify no active sessions, switch the complete frontend/API release together, and keep the old Firestore read-only/intact. Before admitting students, smoke test login, schedule creation, student start, heartbeat, finish, teacher monitor and admin. If issues arise before real use, switch all traffic back. After new writes begin, rollback requires an explicit reconciliation/export decision; switching to Firestore would omit all Turso-era data. Retain old resources until user authorizes deletion.

## 10. Project specifications and implementation phases

1. Contract and safety inventory: golden fixtures, redacted schemas and deployment review.
2. Rust service foundation and Turso compatibility spike: transport, transactions, migrations, health and bootstrap.
3. Identity and account administration: auth, roles, revocation, CSRF, rate controls.
4. Exams and student lifecycle: all student and teacher attempt transitions, atomic audit.
5. Teacher dashboard, monitoring, logs, settings and pagination.
6. SvelteKit CSR conversion: static assets, session guard, page loads, API routing, loading/offline states.
7. Container/CI and staging Cloud Run deployment with secret isolation.
8. Full acceptance and measured 20/150-user performance/cost comparison.
9. User-approved production cutover, rollback and post-release monitoring.

Detailed task order and checks are in `docs/superpowers/plans/2026-11-15-rust-turso-csr-migration.md`. No phase is complete merely because a unit test passes; each requires the listed integration and behavioral gate.

## References

- SvelteKit routing and rendering: https://svelte.dev/docs/kit/routing
- Rust libSQL remote client API: https://docs.rs/libsql/latest/libsql/struct.Builder.html
- Turso Singapore region announcement: https://turso.tech/blog/turso-cloud-now-runs-in-singapore-and-frankfurt
- Cloud Run cost optimization: https://cloud.google.com/run/docs/tips/services-cost-optimization
- Cloud Run traffic and rollback: https://cloud.google.com/run/docs/rollouts-rollbacks-traffic-migration
