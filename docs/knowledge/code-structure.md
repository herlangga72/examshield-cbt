---
type: Repository Code Map
title: ExamShield repository structure
description: Directory-by-directory map of the frontend, Rust service, tests, tooling, and operational documentation.
tags: [repository, code-structure, frontend, backend, tests]
timestamp: 2026-11-16T03:23:00Z
status: stable
sources:
  - resource: ../../src
    id: frontend-source
    title: SvelteKit application source
  - resource: ../../backend/src
    id: backend-source
    title: Rust application source
  - resource: ../../tests
    id: frontend-tests
    title: Node and Playwright tests
  - resource: ../../.github/workflows/ci.yml
    id: ci-workflow
    title: Checks-only CI workflow
---
# Purpose

Use this map to find the right home for a change before editing. It describes the current layout observed in the repository. Feature directories and filenames may evolve; check the tree and imports when the code disagrees with this guide.

# Repository map

| Path | Responsibility | Typical changes |
|---|---|---|
| `src/routes/` | SvelteKit pages, layouts, page data loading, and frontend route files | Page UI, route layouts, client-side page behavior |
| `src/routes/api/` | SvelteKit API route files retained in source; the deployed static SPA build does not itself execute server endpoints | Treat as legacy/compatibility source unless deployment configuration proves otherwise; verify Rust API ownership before changing behavior |
| `src/lib/components/` | Reusable Svelte UI components | Shared dialogs, overlays, forms, and display components |
| `src/lib/api/` | Shared browser API client | Request serialization, credentials, and common API error handling |
| `src/lib/client/` | Browser-only utilities such as CSV export | Browser-specific helper behavior |
| `src/lib/*.js` | Cross-page frontend policies and pure helpers | Exam timing, polling, phase transitions, proctoring, time conversion |
| `src/lib/server/` | Earlier SvelteKit server-side domain/data modules retained in source | Legacy/transition source for the static SPA/Rust service topology; avoid assuming these own the current Rust API |
| `backend/src/main.rs`, `lib.rs` | Rust binary startup and library entry points | Process setup, shared crate exports |
| `backend/src/router.rs` | Axum route registration and middleware composition | API route wiring and global HTTP behavior |
| `backend/src/config.rs`, `error.rs` | Runtime configuration and shared error representation | Environment parsing, fail-closed startup validation, error types |
| `backend/src/auth/` | Authentication handlers, sessions, cookies, CSRF, password verification, guards | Login/session and authorization behavior |
| `backend/src/accounts/`, `exams/`, `attempts/` | Feature areas for account, exam, and attempt HTTP/domain/persistence behavior | Feature-specific handlers, models/lifecycle, repositories |
| `backend/src/monitoring/`, `audit/`, `settings/` | Teacher monitoring, audit events, and portal settings | Operational views, audit contracts, settings behavior |
| `backend/src/rate_limit/` | Rate-limit policy and client identity resolution | Abuse controls and proxy identity handling |
| `backend/src/storage/` | Database connection, adapter, and migration execution | Storage lifecycle and database adapter behavior |
| `backend/src/bin/` | Additional Rust executables | Bootstrap and migration command-line programs |
| `backend/migrations/` | Ordered SQL schema changes and schema checks | Add a forward migration and update relevant migration tests/docs |
| `tests/*.test.js` | Node test-runner tests for frontend/shared utilities and contracts | Unit and contract coverage close to existing test conventions |
| `tests/migrate-firestore/` | Offline and guarded migration tooling tests with synthetic fixtures | Migration transformation, CLI, and safety tests |
| `tests/e2e/` | Isolated Rust + built SPA Playwright suite | Full application/browser flows against local synthetic data |
| `e2e/` | Older frontend Playwright suite/configuration | Check which suite CI and current changes exercise before adding tests |
| `scripts/` | Build, migration, benchmark, and operational helper scripts | Non-application tooling; preserve safety guards for remote operations |
| `docs/knowledge/` | OKF 0.2 knowledge bundle | Source-grounded concepts with YAML frontmatter and bundle-relative links |
| `docs/contracts/`, `docs/deploy/` | Detailed behavioral contracts and deployment/runbook material | Update the owner document when its contract or operation changes |
| `.github/workflows/ci.yml` | Checks-only automation | Validation only; do not add deployments without separate approval |

# Main request flow

```mermaid
flowchart LR
    Browser --> SPA[src/routes and src/lib]
    SPA -->|same-origin API| Router[backend/src/router.rs]
    Router --> Feature[backend/src feature module]
    Feature --> Storage[backend/src/storage]
    Storage --> DB[(Turso/libSQL)]
    Tests[tests and backend/tests] -. verify .-> SPA
    Tests -. verify .-> Router
```

For a feature change, trace the whole vertical slice: frontend component/page, shared API client, Rust route, feature handler/domain operation, repository/storage call, schema/migration impact, and tests. Not every change touches every layer. Avoid moving business rules into UI-only code or embedding SQL in route wiring when existing repositories define a boundary.

# Test locations

- Frontend utilities/UI contracts: add or extend a focused test under `tests/` using the existing `node:test` style.
- Rust modules: add unit tests beside the module when private behavior is involved, or integration tests under `backend/tests/` for public route/database behavior.
- Schema changes: update SQL migrations and run `backend/migrations/tests/schema_test.sh` plus the Rust migration tests.
- End-to-end behavior: use `tests/e2e/` for the isolated local Rust + static SPA workflow. Consult `tests/e2e/README.md` before changing its isolation guarantees.

# Related concepts

- [Architecture](/architecture.md)
- [Naming conventions](/naming-conventions.md)
- [Developer setup](/setup.md)

# Citations

Directory descriptions are based on the repository paths listed in `sources`, Rust module declarations, and the checked-in workflow. SvelteKit API/server files are described as retained source rather than active SPA runtime because this app is built as a static SPA and CI E2E uses the Rust service. This map intentionally calls out legacy/parallel trees rather than presenting all files as active runtime owners.
