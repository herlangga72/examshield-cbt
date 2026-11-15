# Staging benchmark and cost comparison contract

Status: harness implemented, not run against staging. No remote service was
contacted, no deployment was performed, and no measured performance or cost
result is claimed in this repository.

Owned files:

- `scripts/bench-lib.mjs`
- `scripts/bench-loadtest.mjs`
- `scripts/bench-cost.mjs`
- `scripts/bench.test.mjs`
- `docs/contracts/cost-comparison.md`

This contract implements the approved 20/150 synthetic workload and the
transparent cost-comparison portion of Task G2. It does not deploy, provision
staging resources, read `.env`, use production data, or invent provider prices.

## 1. Non-negotiable safety rules

The load driver refuses to start unless all of the following hold.

1. `--allow-origin` or `BENCH_ALLOWED_ORIGINS` contains the exact target origin.
   There is no default target.
2. The base URL is an origin only. Credentials, paths, queries and fragments are
   rejected.
3. Loopback targets may use `http:`. Every non-loopback target must use `https:`.
4. Documented production identifiers such as `examshield-cbt-2026` are refused
   even if someone allowlists them. Host labels `prod`, `production`, `prod-*`,
   `*-prod`, `production-*` and `*-production` are also refused.
5. Redirects are disabled. A staging URL cannot redirect the driver to another
   origin.
6. `--dry-run` validates the target and prints the deterministic plan without
   sending any request or reading teacher credentials.
7. Teacher credentials are accepted only through named environment variables or
   a JSON file with no group/world permissions. Credentials are never command
   line arguments, never written to the report, and never printed.
8. Only synthetic identities and synthetic reasons are sent. No Google Form is
   opened or submitted. No real NISN, cookie, token, form URL, webhook target or
   production record is embedded in this repository.

The production guard is a safety barrier, not proof of environment identity.
The operator must still confirm the staging project and budget before a run.

## 2. Approved synthetic workload

Fixed policy:

| Item | Value |
|---|---:|
| Identity pool | 150 synthetic students |
| Approved run sizes | 20 pilot, 150 peak |
| Seed | 12345 by default |
| Student start burst | randomized over 120 s |
| Student heartbeat | 8000 ms, plus or minus 20 percent (6400 to 9600 ms) |
| Teacher monitoring view | 30 s, plus or minus 20 percent |
| Teacher dashboard view | 30 s, plus or minus 20 percent |
| Warm-up | 60 s |
| Measured steady state | 900 s |
| Total timeline | 1080 s before setup and cleanup |
| Reconnect offline period | 20 s |
| Exam duration | 90 minutes |
| Form submissions | none |

Identities are generated deterministically:

- name `Siswa Uji 001` through `Siswa Uji 150`
- NISN `SYN-001` through `SYN-150`
- client ID `bench-<seed>-001` through `bench-<seed>-150`

The run emits a SHA-256 workload fingerprint covering the seed, selected
students, start offsets, durations and lifecycle timings. Baseline and candidate
runs must declare the same fingerprint before their costs are compared.

### 2.1 Request mix

Each student performs one public unlock, then periodic device-bound heartbeats
until the run ends or the attempt becomes `finished`/`expired`. The teacher
session performs:

- one initial `GET /api/teacher/monitoring` snapshot
- repeated `GET /api/attempts?status=open&limit=500&since=...` deltas
- a full `GET /api/attempts?status=open&limit=500` refresh at most once per 60 s
- repeated `GET /api/teacher/dashboard`

Lifecycle events during the measured window:

- 20 percent: one synthetic student violation
- 40 percent: one teacher extension of one minute
- 60 percent: the reconnect student goes offline for 20 s and resumes with the
  same attempt ID and client ID
- 80 percent: teacher force-end of one attempt, so the client must observe a
  removed/finished row

The measured window includes heartbeats, teacher polling and the lifecycle
events. Setup, cold-start probe and cleanup are reported separately.

### 2.2 Planned request volume, not a measurement

A local dry-run with seed 12345 and the approved 1080 s timeline planned:

| Students | Scheduled measurement requests | Planned measurement rate |
|---:|---:|---:|
| 20 | 2329 | about 2.59 requests/s |
| 150 | 16945 | about 18.83 requests/s |

These are scheduling counts from the deterministic plan, not observed traffic.
They exclude retries and failures. Heartbeats dominate the rate.

### 2.3 Rate-limit precondition

Login and student unlock are rate limited per source address. The current
student unlock limit is 8 requests per 5 minutes per address and exam. A
single-source 150-student start burst cannot pass that limit. The harness does
not bypass or spoof rate limits. On a 429 unlock it stops, exits nonzero and
records an actionable failure.

The staging environment must either provide an approved, explicitly documented
test-only rate-limit exemption for the synthetic source, or the run must be
prepared with a separately approved attempt-provisioning mechanism. Until then
the 20-student run is also limited to 8 unlocks per 5 minutes from one address.
Do not disable rate limiting on production.

## 3. What the harness measures

Per route and phase, the harness records:

- request count
- success and failure count
- timeouts, network errors and retries
- status-code distribution
- min, mean, p50, p95, p99 and max observed HTTP latency in milliseconds

Correctness checks cover:

- teacher login and exam readiness
- all students unlocked
- every created attempt had at least one successful heartbeat
- violation counter increased
- extension count increased
- reconnect resume succeeded
- force-end returned `finished`
- no unexpected 5xx, timeout or network failure

The report also records the observed measurement-window request count and
requests per second.

The harness does **not** measure:

- server-side database query latency separately from endpoint latency
- browser rendering, device CPU, or client-side polling drift
- Cloud Run vCPU-seconds, GiB-seconds, instance count or billable seconds
- Firestore document reads/writes/deletes/storage
- Turso rows read/written/storage
- network egress
- provider invoices, discounts, taxes or free-tier credits
- a representative cold start unless `--cold-start` is used in a separate run

Those values must be collected from the provider for the same run window. A
request latency is not a cost measurement.

## 4. Baseline and candidate definitions

Baseline:

- Bun plus Firestore service on Cloud Run Jakarta
- same synthetic dataset, seed, schedule and measurement window
- record the actual Cloud Run region, CPU, memory, min/max instances, concurrency
  and billing mode
- record the actual Firestore location and operation counters

Candidate:

- Rust plus Turso service on Cloud Run Jakarta
- Turso in Singapore, reported explicitly
- same workload fingerprint, student count, schedule and measurement window
- record the same Cloud Run shape and billing mode

Do not treat the two databases' operation units as equivalent. Firestore reads,
writes, deletes and storage are distinct. Turso rows read, rows written and
storage are distinct. Do not compare a Firestore document read with a Turso row
without documenting the mapping and measuring the actual counters.

Any unavoidable difference must be recorded and excluded from a like-for-like
claim. A faster or cheaper result is not presumed.

## 5. Commands

### 5.1 Local verification, no network

```sh
node --test scripts/bench.test.mjs
```

### 5.2 Dry-run plans

```sh
node scripts/bench-loadtest.mjs \
  --base-url http://127.0.0.1:5199 \
  --allow-origin http://127.0.0.1:5199 \
  --students 20 \
  --dry-run
```

```sh
node scripts/bench-loadtest.mjs \
  --base-url https://<explicit-staging-origin> \
  --allow-origin https://<explicit-staging-origin> \
  --students 150 \
  --dry-run
```

The dry-run prints the target safety result, workload settings, start offsets,
planned request mix, lifecycle schedule, cleanup plan, unknown cost inputs and
the deterministic fingerprint. It reads no credentials.

### 5.3 Real staging run

```sh
export BENCH_TEACHER_USERNAME='<synthetic staging teacher>'
export BENCH_TEACHER_PASSWORD='<test-only password>'
node scripts/bench-loadtest.mjs \
  --base-url https://<explicit-staging-origin> \
  --allow-origin https://<explicit-staging-origin> \
  --students 20 \
  --seed 12345 \
  --json-out "test-results/bench-20.json"
```

Repeat with `--students 150`. Use `--cold-start` in a separate, isolated run.
Use `--exam-id` only for an existing synthetic staging exam with a form URL or
configured global form. Otherwise the harness creates one synthetic exam and
deletes it during cleanup.

Run 20 and 150 with the same backend settings and the same seed. Record the
actual start and end timestamps for provider metric collection.

### 5.4 Cost calculation

```sh
node scripts/bench-cost.mjs \
  --baseline baseline-metrics.json \
  --candidate candidate-metrics.json \
  --prices verified-prices.json \
  --out cost-report.json
```

Exit code 0 means both totals were computed. Exit code 2 means a usage or price
input is missing, or arguments are invalid. The calculator still prints the
report with `null` totals and a `missingInputs` list.

## 6. Metric and price schemas

### 6.1 Baseline metrics

```json
{
  "provider": "firestore",
  "label": "baseline-bun-firestore",
  "runId": "bench-12345-20-1760000000000",
  "students": 20,
  "measuredDurationSeconds": 900,
  "workloadFingerprint": "<same value for both sides>",
  "cloudRun": {
    "vcpuSeconds": null,
    "gibSeconds": null,
    "requests": null,
    "egressGiB": null,
    "peakInstances": null,
    "billedInstanceSeconds": null
  },
  "database": {
    "reads": null,
    "writes": null,
    "deletes": null,
    "storageGiBMonths": null,
    "egressGiB": null
  }
}
```

### 6.2 Candidate metrics

```json
{
  "provider": "turso",
  "label": "candidate-rust-turso",
  "runId": "bench-12345-20-1760000000000",
  "students": 20,
  "measuredDurationSeconds": 900,
  "workloadFingerprint": "<same value for both sides>",
  "cloudRun": {
    "vcpuSeconds": null,
    "gibSeconds": null,
    "requests": null,
    "egressGiB": null,
    "peakInstances": null,
    "billedInstanceSeconds": null
  },
  "database": {
    "rowsRead": null,
    "rowsWritten": null,
    "storageGiBMonths": null,
    "egressGiB": null
  }
}
```

Every null shown above is an intentionally unknown input. Replace it only with
a value observed for the same run window, or with an explicit `0` if the
provider reports zero.

### 6.3 Price inputs

```json
{
  "currency": "USD",
  "asOf": "<verified date>",
  "source": "<provider price page or billing agreement>",
  "cloudRun": {
    "vcpuSecondUsd": null,
    "gibSecondUsd": null,
    "requestUsd": null,
    "egressGiB": null
  },
  "firestore": {
    "documentReadUsd": null,
    "documentWriteUsd": null,
    "documentDeleteUsd": null,
    "storageGiBMonthUsd": null,
    "egressGiB": null
  },
  "turso": {
    "rowsReadUsd": null,
    "rowsWrittenUsd": null,
    "storageGiBMonthUsd": null,
    "egressGiB": null
  }
}
```

All prices are per one unit. If a provider publishes a per-million rate, convert
it to a per-request rate before entering it and record the conversion in
`source`. This repository does not encode, imply or cache provider prices. Free
tier credits are not subtracted.

## 7. Cost formulas

The calculator uses only observed usage multiplied by operator-supplied unit
prices. For each side:

```text
Cloud Run cost =
    cloudRun.vcpuSeconds        * cloudRun.vcpuSecondUsd
  + cloudRun.gibSeconds         * cloudRun.gibSecondUsd
  + cloudRun.requests           * cloudRun.requestUsd
  + cloudRun.egressGiB          * cloudRun.egressGiB

Firestore database cost =
    database.reads               * firestore.documentReadUsd
  + database.writes              * firestore.documentWriteUsd
  + database.deletes             * firestore.documentDeleteUsd
  + database.storageGiBMonths    * firestore.storageGiBMonthUsd
  + database.egressGiB           * firestore.egressGiB

Turso database cost =
    database.rowsRead            * turso.rowsReadUsd
  + database.rowsWritten         * turso.rowsWrittenUsd
  + database.storageGiBMonths    * turso.storageGiBMonthUsd
  + database.egressGiB           * turso.egressGiB

Total = Cloud Run cost + database cost

Per student-hour =
  Total / (students * measuredDurationSeconds / 3600)
```

If any usage or price used by a side is unknown, that side's total is `null` and
the report lists the missing paths. The calculator never substitutes zero or an
invented rate.

Comparison is allowed only when:

- both sides have the same non-empty workload fingerprint
- student counts are equal
- measured durations differ by at most one second

Otherwise the report says `comparable: false` and provides no difference.

Full-hour extrapolation is allowed only as an explicit arithmetic projection
from the measured window. It is not a bill, does not include idle time, minimum
instance charges, free-tier behavior, discounts, taxes or price changes, and
must be labelled as a projection. Collect at least a 15-minute steady-state
window as specified before projecting.

## 8. Report content

A real load-test report includes:

- safety result and allowlisted origin
- exam ID and whether it was created by the harness
- workload fingerprint, seed and start offsets
- planned request mix and observed request counts
- per-route p50/p95/p99, failures, timeouts and status codes
- start-burst, warm-up, measurement and cleanup summaries
- correctness assertions and sanitized failure samples
- attempts created and heartbeat count
- cold-start probe if requested, reported separately
- externally required infrastructure and database fields
- cleanup actions
- explicit limitations

It does not include passwords, cookies, tokens, real student data or response
bodies from failed requests.

## 9. Cleanup

Default cleanup runs even when the workload fails or is interrupted:

1. Force-end every synthetic attempt this run created and did not already finish.
2. Delete the exam this harness created, only if the run created it.
3. Log out the synthetic teacher session.
4. Record counts of successful and failed cleanup actions.

Attempt rows remain in the staging database because the current API has no
attempt deletion endpoint. After operator review, reset or delete only the
disposable staging database and only staging-owned resources. Never delete the
production Firestore database, production Turso database, production Cloud Run
service or production Hosting site during this process.

`--keep-resources` deliberately skips attempt force-end and exam deletion for
debugging. It must not be used to leave shared staging resources dirty without
an explicit owner decision.

## 10. Baseline limits and stop conditions

Stop and do not compare if any of these occurs:

- target safety refusal
- unexpected 401/403 during the run
- unlock or login 429 caused by per-address limits
- any unexpected 5xx, timeout or network failure
- incomplete unlock set or missing heartbeat coverage
- lifecycle event missing or returning the wrong state
- different workload fingerprints, student counts or measurement durations
- missing provider metrics or unverified prices
- production resources or data were touched
- the staging budget or spend cap is not visible

The operator must approve explicit p95 latency, error-rate, budget and promotion
thresholds after seeing measured results. No thresholds are implied by this
document, and a cheaper or faster result does not authorize cutover.

## 11. Verification performed for this implementation

Local commands run on 2026-11-15:

```sh
node --check scripts/bench-lib.mjs
node --check scripts/bench-loadtest.mjs
node --check scripts/bench-cost.mjs
node --test scripts/bench.test.mjs
```

Observed: 20 tests passed, 0 failed.

Dry-runs run locally:

- 20 students, loopback target, seed 12345, approved defaults
- 150 students, loopback target, seed 12345, approved defaults
- production origin `https://examshield-cbt-2026.web.app` with the same origin
  explicitly allowlisted, which exited 2 and wrote no stdout report

A separate 75 s local mock run exercised the real request loop with 20 synthetic
students. It completed all lifecycle assertions, recorded 20 unlocks and 173
heartbeats, force-ended 19 unfinished attempts, deleted only its own synthetic
exam, and logged out. The mock is a local protocol fixture, not a staging target
and not a performance or cost result.

No request was sent to a remote service. No staging or production metrics exist
in this repository, so no latency, capacity, savings or cost result is reported.
