# Performance audit

Date: 2026-11-15. Scope: static inspection of database drivers, exam heartbeats, teacher dashboard and monitoring. No production profiling or load test was performed. Findings describe potential bottlenecks, not measured speedups.

## Priority 1: Reduce dashboard database reads

- Evidence: `src/routes/teacher/+page.server.js:10-14` loads exams, up to 1,000 logs, active attempts and attempts changed over 24 hours on every dashboard refresh. `src/lib/server/attempts.js:722-732` runs both attempt queries, which can overlap. `src/routes/teacher/+page.svelte:109-128` refreshes using `invalidateAll()` every 15 seconds in the foreground.
- Impact: Each open dashboard can repeatedly retrieve hundreds or thousands of documents, even when nothing changes. This increases database cost and latency with usage.
- Recommendation: Measure reads and response time per refresh. Replace full refreshes with a purpose-built summary endpoint, incremental updates or carefully maintained aggregate documents, and load only the recent activity rows displayed. Design aggregate updates for retry and concurrency correctness. Consider a short shared cache with explicit staleness and invalidation rules.
- Correctness: Existing 1,000-item query limits can truncate statistics, and independently capped active/changed result sets can overlap. Handle pagination or make counts explicitly approximate before relying on them.

## Priority 2: Size heartbeat load to exam requirements

- Evidence: `src/lib/polling.js:9-17` sets a 5-second foreground heartbeat. `src/lib/server/attempts.js:303-336` reads attempt status, while `src/lib/server/db/firestore.js:301-311` queries one document with a field projection. Projection reduces payload size but not the document-read count.
- Impact: As a rough baseline, 1,000 foreground students produce about 200 requests and 200 attempt-document reads per second, before latency, jitter and other traffic. Each additional teacher session with a valid cookie may also incur an account read on requests (`src/hooks.server.js`, `src/lib/server/auth.js:95-101`).
- Recommendation: Load test realistic concurrent students first. If delayed teacher interventions are acceptable, lengthen or adapt intervals, keeping the server deadline authoritative. Evaluate a push-based channel or shared state only if its operational complexity is justified. Do not cache authorization or attempt state without explicit revocation and maximum-staleness guarantees.
- Positive: Existing jitter, failure backoff and smaller heartbeat responses already reduce bursts and payload.

## Priority 3: Replace synchronous whole-file persistence for larger deployments

- Evidence: `src/lib/server/db/file.js:65-70` synchronously serializes and rewrites the entire store for every mutation, including attempts and logs. Lookup and list methods use linear scans and sorting (`:211-289`).
- Impact: With growing history or concurrent writes, serialization and disk I/O block the Node event loop and each write grows with the entire dataset. This matters only when using the file driver.
- Recommendation: Prefer the Firestore driver for multi-instance deployments or migrate local deployments to a transactional indexed database. If maintaining the file driver, measure event-loop delay and file size, use indexed in-memory lookups and a serialized asynchronous write queue, and explicitly preserve crash durability and ordering. Async writes alone do not eliminate full JSON serialization cost.

## Priority 4: Make monitoring pagination safe

- Evidence: `src/lib/server/db/firestore.js:319-329` fetches changed attempts oldest first with a limit. `src/routes/api/attempts/+server.js:20-49` advances `nextSince` to query start minus two seconds, regardless of whether the limited result was complete. Monitoring performs a full refresh once per minute (`src/routes/teacher/monitoring/+page.svelte:72-85`).
- Impact: A burst exceeding the limit can cause changes to be skipped between full refreshes. Full refreshes are also capped, so they cannot guarantee recovery at larger scale. This is a correctness issue as well as a scaling concern.
- Recommendation: Implement paginated deltas with a stable `(updatedAt, document ID)` cursor, drain pages before advancing the watermark, and support paginated initial snapshots. Test equal timestamps, concurrent writes, more than 500 changes and reconnects. Ensure database indexes support the chosen query.

## Priority 5: Reduce unnecessary work in local data and login paths

- Evidence: `src/lib/server/attempts.js:141-150` reads all attempts for a student and sorts them to find a non-finished attempt. The file driver's scans and sorts include complete history even when returning a small limit (`src/lib/server/db/file.js:211-289, 294-298`).
- Impact: Login and dashboard costs grow with retained history, particularly in the file driver.
- Recommendation: Query the relevant current attempt using an indexed state or maintain a separate current-attempt record. Preserve the existing single-active-session rules using an atomic operation, not just a faster query. Add archival/retention policies only after confirming audit requirements.

## Smaller improvements

- `src/lib/polling.js:53-58` caps all delays at 30 seconds, so the configured 60-second hidden dashboard interval never occurs. Separate the normal hidden interval from the failure backoff cap and test both. A longer hidden interval reduces background traffic but increases staleness.
- `src/lib/server/db/firestore.js:150-155, 185-190` reads, writes and reads again for account/exam updates. Where the return contract permits, use one write and construct the response from already-read state, or use an appropriate transaction. Preserve missing-document and concurrent-update behavior.
- Avoid optimizing UI countdown rendering or introducing caching until browser profiling and request metrics show these are meaningful bottlenecks.

## Suggested validation plan

1. Record driver, instance count, data sizes and representative workload. Instrument p50/p95/p99 latency, requests/sec, Firestore reads/writes, error rates, CPU, memory and event-loop delay. Existing attempt endpoint exposes `Server-Timing`.
2. Load test exam start bursts, sustained heartbeats, teacher dashboards and monitoring, violations, extensions and session expiry using isolated test data. Include 100, 500 and 1,000 concurrent students where representative, with target latency and freshness agreed in advance.
3. Address the highest measured bottleneck, compare the same workload before and after, and verify audit durability, authorization revocation and exam timer correctness.
4. Add regression tests for large result sets, equal timestamps, polling visibility and concurrent transitions. Existing unit tests are not a performance benchmark.

## Verification and limits

`npm test`: 57 passed, 0 failed. This is a focused static audit, not an exhaustive security review, production benchmark or end-to-end validation. No application code was changed.
