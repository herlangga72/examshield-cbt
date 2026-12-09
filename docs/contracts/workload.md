# Workload and Polling Baseline

Status: Task A2 of `docs/superpowers/plans/2026-11-15-rust-turso-csr-migration.md`
Captured: 2026-11-15
Sources inspected: `src/lib/polling.js`, `src/lib/exam-policy.js`, `src/lib/exam-timer.js`,
`src/routes/+page.svelte`, `src/routes/teacher/+page.svelte`,
`src/routes/teacher/monitoring/+page.svelte`, `src/routes/api/attempts/+server.js`,
`src/routes/api/attempts/[id]/heartbeat/+server.js`,
`src/routes/api/exams/[id]/unlock/+server.js`, `src/lib/server/attempts.js`,
`tests/polling.test.js`, `tests/exam-timer.test.js`, `e2e/student-flow.spec.js`.

This document records observed behavior. It does not change application code.

## 1. Current polling policy

`src/lib/polling.js` exports the frozen object `POLLING_POLICY`:

| Key | Value | Meaning |
|---|---:|---|
| `examActiveMs` | 5,000 ms | student heartbeat while the exam page is visible |
| `examHiddenMs` | 15,000 ms | student heartbeat while the exam page is hidden |
| `teacherActiveMs` | 5,000 ms | monitoring poll while the page is visible |
| `teacherHiddenMs` | 15,000 ms | monitoring poll while the page is hidden |
| `dashboardActiveMs` | 15,000 ms | teacher dashboard poll while visible |
| `dashboardHiddenMs` | 60,000 ms | teacher dashboard poll while hidden, configured |
| `maxBackoffMs` | 30,000 ms | hard cap applied to every computed delay |
| `jitterRatio` | 0.2 | jitter is +/-20 percent |

Observed call sites:

- Student page (`src/routes/+page.svelte`) schedules a self-rescheduling heartbeat with
  `examActiveMs`/`examHiddenMs`.
- Monitoring page (`src/routes/teacher/monitoring/+page.svelte`) schedules the delta poll with
  `teacherActiveMs`/`teacherHiddenMs`. Its visible copy says "5 detik saat halaman aktif".
- Dashboard page (`src/routes/teacher/+page.svelte`) schedules refresh with
  `dashboardActiveMs`/`dashboardHiddenMs`.
- Monitoring also performs a full snapshot when `Date.now() - lastFullSync >= 60000`, otherwise
  it requests `GET /api/attempts?status=open&limit=500&since=...` as a delta.

Summary: current foreground intervals are 5 s for students and monitoring, 15 s for the
dashboard. Current hidden intervals are 15 s for students and monitoring and a configured 60 s
for the dashboard.

## 2. Effective delay calculation

`jitteredDelay(baseMs, random)` uses `random` in `[0, 0.999999]` and computes:

```text
factor = 1 + (random * 2 - 1) * 0.2
delay  = round(baseMs * factor)
```

So the range is 80 percent to (approximately) 120 percent of the base. Examples with a 5,000 ms
base: 4,000 ms at `random = 0`, 5,000 ms at `random = 0.5`, 6,000 ms at `random = 0.999999`.

`nextPollDelay` selects the hidden or active base, applies exponential backoff when
`failures > 0`, then applies jitter, then clamps to `maxBackoffMs`:

```text
base    = hidden ? hiddenMs : activeMs
backoff = failures > 0 ? min(30000, base * 2 ** min(failures, 4)) : base
delay   = min(30000, jitteredDelay(backoff, random))
```

Consequences:

- Retry intervals are capped at 30,000 ms, not the number of retries. Polling continues
  indefinitely after failures, one request at a time, at up to 30 s intervals.
- With a 5,000 ms active base and `random = 0.5`, the retry sequence is 5,000, 10,000, 20,000,
  30,000, 30,000, ... ms. Other `random` values jitter each retry, but the final clamp still
  bounds it at 30,000 ms.
- The first failure is delayed 8,000 to 12,000 ms at a 5,000 ms base because jitter applies to
  the doubled interval.
- When the pre-jitter backoff already equals the cap, the trailing clamp compresses the upper
  half of the jitter range to exactly 30,000 ms.

### 2.1 The 60 s hidden dashboard interval is capped at 30 s

`dashboardHiddenMs` is configured as 60,000 ms, but `nextPollDelay` always ends with
`Math.min(maxBackoffMs, ...)`. Since `maxBackoffMs` is 30,000 ms, every hidden dashboard delay
computes as follows:

```text
jitteredDelay(60000, random) = 48,000 to 72,000 ms
min(30,000, 48,000..72,000)   = 30,000 ms
```

Measured with the real module on 2026-11-15:

```text
dashboard hidden rand=0          -> 30000
dashboard hidden rand=0.5        -> 30000
dashboard hidden rand=0.999999   -> 30000
```

Therefore the effective hidden dashboard period is 30 s, not the configured 60 s. The
migration spec §7 explicitly requires that hidden dashboard polling be 60 s and that normal
hidden intervals not be clamped by the retry-backoff cap. This is a defect in the current
client, and it is why the accepted target policy separates normal hidden intervals from the
retry cap.

### 2.2 The monitoring panel follows locked students at 5 s

The unlock code rotates server-side on every unlock, so the code shown in the panel is only
valid until the next release. A 30 s monitoring interval could display a spent code for up to
30 s after a second lockdown, which reads to the teacher as "the second lockdown cannot be
unlocked".

`POLLING_POLICY.teacherLockedMs` is 5,000 ms. The monitoring page switches to that base while
any student on screen is locked or carries strikes, and returns to `teacherActiveMs`
(30,000 ms) once the room is clean. The extra traffic is bounded by the number of locked
students, not by class size: one locked student polls at 0.17 to 0.25 req/s instead of 0.028
to 0.042 req/s, and only while the lock lasts.

## 3. Visibility and reconnect behavior

- Student page: `visibilitychange` while hidden calls `scheduleHeartbeat()` using the hidden
  base. Returning to visible resets failure count and calls `checkAttemptStatus()`
  immediately, then the normal schedule resumes.
- Student heartbeat pauses while `heartbeatBusy` is true, preventing overlapping requests.
  Terminal responses (`409`, `404`, `403`, or `finished`) end the local session. Non-terminal
  failures increment the failure counter and feed backoff.
- A dropped connection can leave the heartbeat waiting out a backoff step. The page also
  listens for the browser `online` event and retries immediately with the failure counter reset.
- Monitoring and dashboard pages: returning to visible resets failures and refreshes
  immediately. Hiding the page reschedules using the hidden base.
- Reconnect after reload: the student page persists `{id, examId}` in `localStorage`, then
  calls `POST /api/attempts/:id/resume` with the same `clientId`. The server deadline is
  authoritative, so the reload does not add time. Resume inside 1,500 ms is treated as a
  grace window; later resumes are counted as reload violations by `src/lib/server/attempts.js`.
- `e2e/student-flow.spec.js` currently covers only the login form and the exam list. It does
  not exercise heartbeat, polling, reload, reconnect, or offline behavior. Those remain
  browser-test gaps for Task F2.

## 4. Server-authoritative timer

The countdown is deadline-based, not decrement-based.

- `POST /api/exams/:id/unlock` returns `attempt.deadline` (Unix milliseconds) and
  `attempt.remainingSeconds` alongside `serverNow`.
- The student page stores `secondsLeft`, then `startTimer()` sets
  `examDeadline = Date.now() + secondsLeft * 1000` and recomputes every 1,000 ms with
  `secondsRemaining(examDeadline)`, which uses `ceil` and clamps at zero.
- Because the page recomputes from an absolute local deadline, a throttled `setInterval` while
  the phone is backgrounded does not accumulate drift. `visibilitychange` also triggers an
  immediate resync and heartbeat.
- A heartbeat whose echoed state still matches (see the API inventory) returns an empty `204`;
  the client keeps its local deadline and counters, so the common beat costs headers only. A
  heartbeat that returns `200` carries fresh `deadline`/`remainingSeconds` and the client resets
  its local deadline. Teacher extensions and expirations therefore replace the local target.
- The server enforces the deadline independently. `effectiveStatus` reports an active attempt
  as `expired` when `deadline <= now`; `remainingSeconds` returns
  `max(0, ceil((deadline - now) / 1000))`; `heartbeatAttempt` conditionally transitions the
  attempt to `expired` at or after the deadline. `Server-Timing` is present on heartbeat and
  attempts responses.
- Client wall-clock offset is not applied to the student countdown. The teacher dashboard and
  monitoring pages do compute `clockOffset = serverNow - Date.now()` for display countdowns.

### Heartbeat delivery and resend

- The 204/200 decision is recomputed from server state on every beat, so it is not a one-shot
  notification. If a 200 body is lost in transit, the client still echoes the old state on the
  next beat and the server sends the full body again. Repeated loss only delays the update by one
  retry, never swallows it.
- Every 10th beat the page sends only `{clientId}` (`FULL_RESYNC_BEATS` in
  `src/lib/features/exams/heartbeat.js`). That forces a full body and re-anchors counters and
  deadline even if a client somehow believed it was already current.
- A 200 whose body is empty or unparsable is treated as "no data" and retried on the normal
  schedule, not as a failure. It cannot silently mark the client as current because no field is
  applied.
- Non-terminal failures back off exponentially from the current base (8 s visible, 30 s hidden)
  up to 60 s, with +/-20 percent jitter. A success, returning to visible, and the `online` event
  all reset the counter to zero.

Validation: `tests/exam-timer.test.js` proves a 30-minute deadline still reports 27:00 after a
simulated two-minute background period. `tests/polling.test.js` proves jitter bounds, hidden
interval selection, exponential backoff with a 60 s cap, and delta merge behavior.

## 5. Target workload scenarios

Accepted policy from spec §7, not yet implemented:

| Client | Foreground | Hidden |
|---|---|---|
| Student heartbeat | 8,000 ms +/-20 percent (6,400 to 9,600 ms) | at least 30,000 ms |
| Teacher monitoring | 30,000 ms +/-20 percent (24,000 to 36,000 ms) | at least 30,000 ms |
| Teacher dashboard | 30,000 ms +/-20 percent (24,000 to 36,000 ms) | 60,000 ms, not clamped by retry cap |

Failed requests keep bounded exponential backoff and explicit offline/retry UI. No delivery SLA
is claimed during faults. Interventions normally reach a foreground student on the next
successful heartbeat.

Derived scheduled request rates, excluding exam-start bursts, admin traffic, and retries:

| Workload | Interval | Per-client rate | Total before jitter |
|---|---:|---:|---:|
| 20 students, target 8 s | 6.4 to 9.6 s | 0.104 to 0.156 req/s | 2.08 to 3.13 req/s |
| 150 students, target 8 s | 6.4 to 9.6 s | 0.104 to 0.156 req/s | 15.6 to 23.4 req/s |
| 20 students, current 5 s | 4.0 to 6.0 s | 0.167 to 0.250 req/s | 3.33 to 5.00 req/s |
| 150 students, current 5 s | 4.0 to 6.0 s | 0.167 to 0.250 req/s | 25.0 to 37.5 req/s |
| 1 teacher monitor, target 30 s | 24 to 36 s | 0.028 to 0.042 req/s | 0.028 to 0.042 req/s |
| 2 teacher views, target 30 s | 24 to 36 s | 0.056 to 0.083 req/s | 0.056 to 0.083 req/s |

These are scheduling rates, not measured latency or capacity claims. The 20-user run models the
pilot. The 150-user run models peak use. The load test must also include the exam-start burst,
where all students unlock near the same time. Separately seed more than 500 synthetic attempts
for a pagination correctness test, without treating that larger dataset as the 150-student load run.

## 6. Reproducible synthetic fixture

The fixture is synthetic only. It must not contain real names, real NISNs, real form URLs, real
webhook destinations, cookies, tokens, or production data.

Fixed parameters:

- Seed: `12345`. Use the same seeded generator for randomized start offsets and per-client
  jitter so runs are reproducible.
- Students: 150 synthetic identities, for example `Siswa Uji 001` through `Siswa Uji 150` with
  unique identifiers `SYN-0001` through `SYN-0150`. The current unlock endpoint only requires a
  non-empty NISN of at most 40 characters, so these identifiers are accepted by the baseline.
  The candidate must accept the identical values.
- Students per run: 20 for the pilot workload and 150 for the peak workload, drawn from the
  same ordered set.
- Teacher: one synthetic teacher account, for example username `syn-teacher-01`, created
  through the normal provisioning path with a generated test-only password that is never
  committed or printed. Two teacher browser views are simulated: one monitoring page and one
  dashboard page.
- Exam: exactly one scheduled exam, with a Jakarta date and start/end times generated relative to the actual run clock so that it is open during the load test, and `duration` 90 minutes. Record those concrete values and reuse them for both runs. PIN and form URL are synthetic.
- Form submissions: none. The form URL points at a local sink or a non-navigated placeholder,
  and the driver never opens or submits a Google Form. Webhook delivery is disabled or sent to
  a local sink.
- Clock injection: use a fixed or supplied clock in unit and integration tests where the code
  allows it. Browser and load-test runs record the real start timestamp and normalize it in the
  report.
- Start distribution: unlock requests are randomized over a 120 s window with a fixed seed.
  Each student receives a distinct `clientId` of at least 8 characters.
- Steady state: 15 minutes per target and size after a separate warm-up, plus a separate
  cold-start run, per Task G2.
- Fixed workflow inside every run:
  1. Initial full snapshot for the teacher views.
  2. At least one violation event from a synthetic student, with a synthetic reason under 200
     characters.
  3. One teacher extension for a running attempt, with a synthetic reason.
  4. One teacher force-end or one student finish, so the client must remove the row.
  5. One controlled reconnect: a student goes offline for roughly 20 s, then resumes with the
     same attempt id and `clientId` through `POST /api/attempts/:id/resume`.
- Allowed origins: staging only. The driver must refuse production origins before sending a
  request.

## 7. Equal workload settings for baseline and candidate

Baseline (Bun plus Firestore) and candidate (Rust plus Turso) runs must use the same:

- Dataset: identical 20 and 150 synthetic identities, one teacher, one exam, seed `12345`.
- Start offsets, jitter sequence, duration, and request order for each virtual student.
- Foreground policy: 8 s +/-20 percent student heartbeat, 30 s +/-20 percent monitoring and
  dashboard, with the same hidden schedule and retry policy.
- Reconnect, violation, extension, and finish timings.
- Cloud Run region and resource shape: Jakarta with matching settings. Keep each database in its designated region, Firestore in its existing baseline location and Turso in Singapore, and report both explicitly.
- Measurement window, warm-up, cold-start separation, and concurrency sweep (20, 80, 150).
- Test driver version, retry limits, and failure-injection schedule.

Differences in backend, SDK, database, or transport are the variables under test. They must not
change the offered load, dataset, or client timing. Record any unavoidable difference and
exclude it from a like-for-like claim.

## 8. Validation performed

Commands run in this workspace on 2026-11-15:

```sh
node --test tests/polling.test.js tests/exam-timer.test.js
```

Observed: 9 tests passed, 0 failed.

```sh
npm test
```

Observed: 59 tests passed, 0 failed.

```sh
node -e "import('./src/lib/polling.js').then(({POLLING_POLICY,nextPollDelay,jitteredDelay}) => { ... })"
```

Observed policy values match Section 1. Hidden dashboard delay measured as 30,000 ms for random
values 0, 0.5, and 0.999999. Exam retry intervals for failures 0 through 6 measured as 5,000,
10,000, 20,000, 30,000, 30,000, 30,000, 30,000 ms at `random = 0.5`. Jitter at 5,000 ms
measured as 4,000, 5,000, and 6,000 ms at the low, midpoint, and upper random values.

Source and test cross-checks:

- `POLLING_POLICY` values and all three polling call sites were read directly.
- The 30 s hidden-dashboard cap follows from the unconditional `Math.min(maxBackoffMs, ...)`
  and was confirmed by execution.
- Deadline semantics were confirmed in `src/lib/server/attempts.js` and the unlock and
  heartbeat handlers.
- `e2e/student-flow.spec.js` was read and contains no polling or reconnect coverage.

## 9. Compatibility decisions and open gaps

- Treat the current 60 s hidden-dashboard value as not implemented. The candidate must honor
  the spec's 60 s hidden dashboard period and must not clamp normal hidden intervals with the
  retry cap.
- Preserve the current rule that retry intervals are capped while retry attempts remain
  unlimited, unless the offline UX is deliberately changed and tested.
- Preserve server-authoritative deadlines and `remainingSeconds` on unlock, resume, and
  heartbeat. Do not replace them with a client-decremented timer.
- Preserve delta polling with a 60 s full-sync repair, or provide a tested stable cursor that
  guarantees each eligible change appears at least once. The current `nextSince` uses
  `startedAt - 2000 ms`, which is the behavior Task E1 must replace for truncated results.
- Browser coverage for polling, reload, reconnect, offline messaging, and visibility changes
  is absent today. Task F2 and Task G2 must add it before cutover.
