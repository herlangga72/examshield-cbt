---
type: Workload and Load Test Plan
title: ExamShield workload and load testing
description: Source-grounded polling behavior and guarded synthetic staging benchmark guidance; no measured capacity claim.
tags: [workload, performance, load-testing]
timestamp: 2026-11-16T03:19:00Z
status: stable
sources:
  - resource: ../contracts/workload.md
    id: polling-baseline
    title: Workload and polling baseline
  - resource: ../contracts/cost-comparison.md
    id: benchmark-contract
    title: Synthetic staging benchmark contract
  - resource: ../../scripts/bench-loadtest.mjs
    id: load-driver
    title: Synthetic load driver
---
# Status

The repository documents a deterministic synthetic staging benchmark, but the benchmark contract states it has not been run against staging. There are no verified observed throughput, latency, error-rate, or maximum-concurrency results in the referenced contract. A planned request count is not a measurement. Do not state a supported student capacity until an approved representative run has produced and retained evidence.

# Current workload behavior

The current polling policy is recorded in [workload baseline](/docs/contracts/workload.md). It describes student heartbeat and teacher monitoring/dashboard polling, visibility changes, jitter/backoff, and server-authoritative exam deadlines. The baseline also records a hidden-dashboard interval mismatch and browser-test gaps. Treat that document as a dated code observation and re-check the implementation when changing polling.

# Approved synthetic benchmark

The [benchmark contract](/docs/contracts/cost-comparison.md) defines the harness safety rules and synthetic scenarios. The current plan uses 20-student pilot and 150-student peak scenarios, deterministic seed 12345 by default, randomized starts, warm-up and steady-state windows, teacher polling, and synthetic lifecycle events. It submits no Google Forms and must not use production records.

The contract also identifies a rate-limit precondition: the single-source start burst cannot pass the normal per-source unlock limit. The harness must not bypass or spoof that limit. Do not run the 150-student scenario until an explicitly approved staging-only approach resolves this precondition.

# Safe procedure

1. Obtain explicit approval for the staging environment, test window, expected provider cost, and cleanup plan. Never target production.
2. Confirm the target is an isolated staging deployment with synthetic accounts/exam data and a dedicated database.
3. Review all harness refusal checks and rate-limit requirements in the contract.
4. Run `--dry-run` first with the exact staging origin allowlisted; verify the planned workload fingerprint and target.
5. Start with the approved 20-student pilot. Supply synthetic staging teacher credentials only through the documented environment variables or restricted credentials file. Do not put credentials in command history or reports.
6. Capture raw JSON output and provider-side time-window metrics: request counts, latency percentiles, errors, service CPU/memory/concurrency/instance counts, database reads/writes/latency/limits, and cost inputs where available.
7. Repeat identical workload fingerprints for comparison. Report results, configuration, dates, limitations, and any failures. Do not extrapolate 150-user or production capacity from a 20-user run.
8. Verify cleanup completed and inspect the staging database for leftover synthetic records.

# Examples

Dry-run only; replace the placeholder with the approved staging origin:

```sh
node scripts/bench-loadtest.mjs \
  --base-url https://<approved-staging-origin> \
  --allow-origin https://<approved-staging-origin> \
  --students 20 \
  --seed 12345 \
  --dry-run
```

A real run is intentionally omitted here to avoid encouraging remote traffic without environment and budget approval. Follow the exact gated invocation in the benchmark contract if and only if those approvals and preconditions are satisfied.

# Reporting template

For every completed run, record: run ID; date/time and timezone; commit/build identifiers; staging project and region (no secrets); student count and seed; workload fingerprint; warm-up and measured durations; provider/service/database configuration; request count and request mix; p50/p95/p99 latency; error and timeout rates; resource usage and provider metrics; measured cost inputs; cleanup result; deviations; and explicit limitations. Store reports as access-controlled artifacts if they reveal operational details. Never include credentials, tokens, cookies, personal data, or production identifiers.

# Related concepts

- [Architecture](/architecture.md)
- [Developer setup](/setup.md)
- [CI and deployment](/ci-deployment.md)

# Citations

All workload-specific statements are sourced from the repository documents and harness listed in `sources`; planned values are explicitly distinguished from measurements.
