---
type: Developer Setup
title: ExamShield local setup
description: Reproducible local prerequisites, configuration boundaries, and verification commands.
tags: [setup, development, testing]
timestamp: 2026-11-16T03:19:00Z
status: stable
sources:
  - resource: ../../package.json
    id: node-scripts
    title: Frontend package scripts
  - resource: ../../backend/Cargo.toml
    id: rust-manifest
    title: Rust backend manifest
  - resource: ../../backend/src/config.rs
    id: backend-config
    title: Runtime environment configuration
---
# Prerequisites

- Node.js 22 or newer and npm.
- Rust toolchain pinned in `backend/rust-toolchain.toml` (currently 1.94.1).
- SQLite tooling for migration/schema checks; CI also installs `libclang-dev` for Rust dependencies.
- Playwright Chromium for browser E2E tests.

# Install and run the frontend

From the repository root:

```sh
npm ci
npm run dev
```

The Vite development server serves the SvelteKit frontend. For a complete application/API browser test, use the isolated runner below, which builds the SPA and launches the local Rust server.

# Backend configuration

The Rust service reads process environment variables. Do not put secrets in checked-in files. Hosted service startup requires valid `TURSO_DATABASE_URL`, `TURSO_AUTH_TOKEN`, `SESSION_SECRET` (at least 32 bytes), an `ALLOWED_ORIGIN` or `PUBLIC_ORIGIN`, and `EXIT_PIN`; production must use `COOKIE_SECURE=true`. Optional `PORT` defaults to 8080 and `STATIC_DIR` defaults to `build`.

Optional proxy identity configuration is either `TRUSTED_PROXY_CIDRS`/`TRUSTED_PROXIES`, or both `TRUSTED_CLIENT_IP_HEADER` and `TRUSTED_CLIENT_IP_SECRET`; the two approaches cannot be combined. See `backend/src/config.rs` for all supported settings and fail-closed validation. Never reuse production credentials for local tests.

# Verification commands

```sh
npm test
node --test tests/migrate-firestore/*.test.mjs
npm run check
npm run build
bash backend/migrations/tests/schema_test.sh
cargo fmt --all --check --manifest-path backend/Cargo.toml
cargo clippy --locked --all-targets --features test-local --manifest-path backend/Cargo.toml -- -D warnings
cargo test --locked --features test-local --manifest-path backend/Cargo.toml
npm ci
npx playwright install --with-deps chromium
npm run build
node tests/e2e/run-local.mjs --skip-build
```

The command list mirrors the checked-in workflow; `cargo` commands may require running within `backend` if local Cargo configuration differs.

# Examples

Local frontend unit and component checks:

```sh
npm test
npm run check
```

Complete isolated browser E2E:

```sh
node tests/e2e/run-local.mjs
```

See [architecture](/architecture.md) for system boundaries and [CI and deployment](/ci-deployment.md) for what GitHub Actions does.

# Safety

Never commit `.env`, service-account JSON, database tokens, session secrets, test-user passwords, or real student/exam data. Use synthetic fixtures and isolated local databases. Confirm target environment before running any command that contacts a remote service.
