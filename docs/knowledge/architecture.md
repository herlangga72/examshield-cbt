---
type: System Architecture
title: ExamShield architecture
description: Current frontend, Rust API, persistence, and security boundaries.
tags: [architecture, frontend, backend, database, security]
timestamp: 2026-11-16T03:19:00Z
status: stable
sources:
  - resource: ../../src/routes
    id: frontend-routes
    title: SvelteKit frontend routes
  - resource: ../../backend/src/router.rs
    id: rust-router
    title: Rust HTTP router
  - resource: ../../backend/src/storage
    id: persistence
    title: Rust storage adapters
---
# Purpose

ExamShield CBT is a browser-based computer-based testing application. The current repository contains a SvelteKit static SPA and a Rust HTTP service. The frontend and API are intended to be served behind one browser origin. The browser communicates with the API and never connects directly to the database.

# Architecture

```mermaid
flowchart LR
    U[Student / teacher browser] -->|HTTPS, same origin| E[Hosting or web edge]
    E -->|static assets and SPA fallback| SPA[SvelteKit static SPA]
    E -->|API and health routes| API[Rust HTTP service]
    SPA -->|same-origin JSON requests| API
    API --> D[Domain and application modules]
    D --> DB[(Turso/libSQL hosted database)]
    D -. optional integration .-> G[Google Sheets webhook]
```

Deployment topology varies by environment. The staging and production documents are explicit plans/runbooks, not by themselves evidence that a deployment occurred. See [CI and deployment](/ci-deployment.md).

# Components

- **Frontend:** SvelteKit routes under `src/routes` are built as a static SPA. Shared browser API behavior lives under `src/lib/api`.
- **HTTP service:** `backend/src/router.rs` registers Rust API routes. The Rust service serves static assets and API/health endpoints.
- **Application/domain:** Rust modules cover authentication, accounts, exams, attempts, monitoring, settings, audit events, rate limiting, and optional webhook dispatch.
- **Persistence:** Rust storage connects to remote libSQL/Turso when configured. Local SQLite is used for isolated tests and migrations. Schema changes are in `backend/migrations`.
- **Build validation:** frontend, migration, Rust, and local browser E2E checks are separate jobs in `.github/workflows/ci.yml`.

# Trust and data boundaries

1. Browser requests are same-origin and use the API; database credentials remain server-side.
2. Cookie-authenticated state-changing requests require configured allowed origins and CSRF protections.
3. Session signing secret, Turso URL/token, exit PIN, and any edge client-IP shared secret are server secrets. Never expose them in frontend build variables or commit them.
4. Forwarded client IP is trusted only through explicitly configured trusted proxy ranges or the custom authenticated edge header. Never treat arbitrary client-provided forwarding headers as authoritative.
5. Production serving fails closed when required database/session/origin/exit-PIN settings are missing. See `backend/src/config.rs` for the authoritative parser and validation.

# Failure and scaling considerations

The service is a stateful application backed by a remote database. Effective capacity depends on request mix, polling behavior, database limits/latency, service concurrency and instance settings, and any proxy/rate-limit configuration. Do not infer supported student capacity from architecture or planned request counts. The load-test document describes the approved synthetic scenarios and the fact that no staging measurements are currently claimed.

# Related concepts

- [Repository structure](/code-structure.md)
- [Naming conventions](/naming-conventions.md)
- [Developer setup](/setup.md)
- [Workload and load testing](/load-testing.md)
- [CI and deployment](/ci-deployment.md)

# Citations

This concept is grounded in repository source files listed in `sources` and linked above. External provider behavior is intentionally not asserted here.
