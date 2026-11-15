# Staging container packaging

Status: image packaging only. Nothing in this document has been deployed, and
no production service, database, Secret Manager version, or `.env` value is
read by these steps.

This document covers Phase G1's image task from
`docs/superpowers/plans/2026-11-15-rust-turso-csr-migration.md` and the
container boundaries in `docs/superpowers/specs/2026-11-15-rust-turso-csr-design.md`
(§3, §5, §6, §8). It owns `Dockerfile`, `.dockerignore`, and this file only.

## Image contract

| Item | Value |
|---|---|
| Build inputs | `package.json`, `bun.lock`, JS/config files under the repository root, `src/`, `static/`, `backend/` source/lock/toolchain/migrations |
| Frontend output | A static SPA directory copied to `/app/static`, expected to contain `index.html` |
| Backend output | `/app/examshield-backend` built with `cargo build --release --locked --bin examshield-backend` |
| Base images | Pinned by digest: Bun 1.4.2, Rust 1.94.1, distroless `cc-debian12:nonroot` |
| Runtime user | UID/GID `65532` (`nonroot`), no shell, no package manager |
| Port | `8080` (`PORT` is still honored if overridden) |
| Static root | `/app/static` (`STATIC_DIR`) |
| CA roots | Provided by the distroless `cc` base image |
| Secrets in image | None. No `.env`, credentials, tokens, local data, or fixture secrets are copied. |

The Rust router matches `/health/live`, `/health/ready`, and `/api/*` before
the static fallback. Unknown `/api/*` paths return JSON `404`; extensionless
non-API paths fall back to `/app/static/index.html`; static paths are resolved
inside `/app/static` with traversal checks.

## Frontend build contract

The frontend stage builds a client-only SPA and validates the output before it
enters the runtime image. The current tree satisfies this contract:
`vite.config.js` uses `@sveltejs/adapter-static` with `fallback: 'index.html'`,
`src/routes/+layout.js` exports `ssr = false`, and `bun run build` invokes
`check-static-build.js`. The Docker build additionally requires all of these:

1. `${STATIC_BUILD_DIR}/index.html` exists (default `build/index.html`).
2. No `${STATIC_BUILD_DIR}/server` directory exists; adapter-node output is
   never accepted.
3. `check-static-build.js` passes: the shell references immutable assets, the
   hashed asset directory is present, no server-only module markers leaked,
   and no live environment secret value appears in the output.

This is intentional: packaging adapter-node server files behind the Rust
static handler would either expose server code or produce a broken SPA. No
workaround build argument is provided because a skip flag could ship an image
with a missing or unchecked frontend.

Legacy `src/routes/api/**` server handlers and `src/lib/server/**` modules may
still exist while their Rust equivalents finish contract testing. adapter-static
does not package them, and `check-static-build.js` fails if their markers leak
into the build. Remove them only after the corresponding Rust routes pass the
Phase A fixtures.

Once the conversion is complete, the frontend assets must contain no server
imports, private environment values, Turso tokens, session secrets, or
passwords. The build checker is the first gate; run the Phase G1/F2
`scripts/check-client-secrets.mjs` scan as the independent gate before
promoting the image.

## Build

From the repository root:

```bash
# Full private staging image.
docker build -t examshield-staging:local .

# Backend-only validation, useful while frontend work is in progress.
docker build --target backend-build -t examshield-staging-backend:local .
```

Build arguments exist only for image pin updates, not for secrets or customer
configuration:

```bash
docker build \
  --build-arg BUN_IMAGE=oven/bun:1.4.2-debian@sha256:... \
  --build-arg RUST_IMAGE=rust:1.94.1-bookworm@sha256:... \
  --build-arg RUNTIME_IMAGE=gcr.io/distroless/cc-debian12:nonroot@sha256:... \
  --build-arg STATIC_BUILD_DIR=build \
  -t examshield-staging:local .
```

Do not put `.env`, a Turso token, or a Secret Manager value in a build
argument, layer, `COPY`, or build-time environment variable. Build-time values
are visible in image metadata.

## Runtime configuration

Inject non-secret configuration as ordinary environment variables and secrets
through Secret Manager. `backend/src/config.rs` fails closed before listening
unless the required values are present.

| Variable | Required to serve | Notes |
|---|---|---|
| `PORT` | No | Defaults to `8080`; Cloud Run sets it. |
| `STATIC_DIR` | No | Set in the image to `/app/static`. |
| `TURSO_DATABASE_URL` | Yes | Singapore test database for staging; non-secret URL. |
| `TURSO_AUTH_TOKEN` | Yes | Secret Manager only. |
| `SESSION_SECRET` | Yes | Secret Manager only; at least 32 bytes. |
| `EXIT_PIN` | Yes | Secret Manager only. |
| `ALLOWED_ORIGIN` or `PUBLIC_ORIGIN` | Yes | Comma-separated exact staging origin(s). |
| `COOKIE_SECURE` | No | Must not be `false` when `APP_ENV=production`. |
| `APP_ENV` | Recommended | Set to `production` on staging so cookie safety is enforced. |
| `TRUSTED_PROXY_CIDRS` | Recommended | Only infrastructure that may supply `X-Forwarded-For`. |
| `GOOGLE_FORM_URL` | No | Legacy fallback when the settings row is empty. |
| `RUST_LOG` | No | Defaults to sanitized `info` logging in the image. |

Never pass secrets as command arguments, shell histories, image build
arguments, or logged values. The process redacts `SecretString` values and
does not log the Turso URL/token.

## Current health behavior

`backend/src/main.rs` verifies the remote database and schema before binding
the listener. A container started without a reachable synthetic staging Turso
database exits with a sanitized configuration or schema error. Therefore:

- `/health/live` and `/health/ready` HTTP smoke checks require a disposable
  staging/test Turso database and test token. Do not point this at production.
- In-process tests cover `200` for `/health/live`, `503` for `/health/ready`
  before readiness, `200` after readiness, and JSON `404` for unknown
  `/api/*`.
- The packaging check can confirm the entrypoint, non-root user, static
  ownership, and fail-closed config behavior without any secret.

This is a current code fact, not a packaging choice. If an unauthenticated
liveness probe must work before database attachment, that is a separate
service change requiring review.

## Local validation without secrets

Run from the repository root:

```bash
# Rust correctness
cargo fmt --manifest-path backend/Cargo.toml --check
cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path backend/Cargo.toml

# Backend container stage (does not build the frontend)
docker build --target backend-build -t examshield-staging-backend:local .

# Runtime image metadata and ownership, once the full build succeeds
docker inspect examshield-staging:local \
  --format 'user={{.Config.User}} entrypoint={{.Config.Entrypoint}} port={{.Config.ExposedPorts}}'
docker run --rm --entrypoint /app/examshield-backend examshield-staging:local
# Expected: sanitized "invalid configuration" or "incomplete or unsafe
# deployment configuration" error and a non-zero exit; no secret values.

# Image content checks (requires a successful full build)
docker run --rm --entrypoint /app/examshield-backend examshield-staging:local --help 2>&1 || true
docker save examshield-staging:local | tar -xO 2>/dev/null | grep -aE 'TURSO_AUTH_TOKEN|SESSION_SECRET|BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY' && exit 1 || true
```

The last command is a coarse sentinel scan; run the Phase G1/F2
`scripts/check-client-secrets.mjs` scan against built assets as the real gate.
Do not treat the coarse scan as sufficient.

## Synthetic staging smoke test

Only after F1/F2 and with a disposable staging database:

```bash
# Run with secrets supplied by the platform, not an image or command line.
docker run --rm -p 8080:8080 \
  --read-only \
  --cap-drop=ALL \
  --security-opt=no-new-privileges \
  --env-file /dev/null \
  -e PORT=8080 \
  -e STATIC_DIR=/app/static \
  -e APP_ENV=production \
  -e COOKIE_SECURE=true \
  -e ALLOWED_ORIGIN=https://staging.example.invalid \
  -e TURSO_DATABASE_URL=libsql://staging-test.invalid \
  -e TURSO_AUTH_TOKEN="$(cat /run/secrets/turso_token)" \
  -e SESSION_SECRET="$(cat /run/secrets/session_secret)" \
  -e EXIT_PIN="$(cat /run/secrets/exit_pin)" \
  examshield-staging:local
```

Then verify from another terminal:

```bash
curl -fsS http://127.0.0.1:8080/health/live
curl -fsS http://127.0.0.1:8080/teacher/login   # SPA index.html, not JSON
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/api/unknown  # 404 JSON
```

Do not use this command against production. The placeholder URL above is not a
valid Turso endpoint; replace it only with a disposable staging/test database
URL held in the staging environment.

## Private staging Cloud Run prerequisites (not executed)

Phase G1 also requires a private staging service. That deployment is outside
this packaging task and must not touch the current production service,
Firebase Hosting, Firestore, or production secrets. When separately
authorized:

- Use a distinct Cloud Run service name, a distinct test Turso token, and
  distinct Secret Manager versions.
- Request 1 vCPU, 512 MiB, region `asia-southeast2`, min instances 0, max
  instances 3, and request-based billing; verify the live settings after
  deployment.
- Keep the service private/authenticated. Do not enable unauthenticated public
  access for staging.
- Give the runtime service account only the Secret Manager and logging
  permissions it needs.
- Keep `firebase.json` and the production traffic path unchanged during
  staging.
- Delete only staging-owned resources during cleanup, by explicit resource
  name; never delete production services, revisions, or database tokens.

## Known blockers and follow-ups

1. **HTTP smoke:** the binary requires a verified remote database at startup.
   Use a disposable staging/test Turso database once available.
2. **CI integration:** `cloudbuild.yaml` still builds the legacy Bun image and
   deploys the production service. It is intentionally not modified here; it
   must be updated in a separately reviewed delivery task.
3. **Legacy routes and modules:** `src/routes/api/**` and `src/lib/server/**`
   remain in the source tree while Rust contract coverage is completed. They
   are not packaged, and the static build checker rejects leaked markers.
4. **Security scan:** run the real client-secret scan after the static build
   exists. The build checker plus a coarse image scan is not a substitute.
5. **Rate-limit shared enforcement:** the image pins the current per-instance
   limiter behavior. This packaging does not claim the production readiness
   gate for shared login/PIN limits.
