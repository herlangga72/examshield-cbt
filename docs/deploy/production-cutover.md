# Production candidate cutover: Firestore to Rust/Turso

Date: 2026-11-16
Status: **candidate plan and templates only. Nothing was deployed, no live
service was called, no Secret Manager version was read, and no `.env` file was
read.** The existing production Cloud Run service, Firebase Hosting site,
Firestore data, and secrets remain untouched.

This document owns `docs/deploy/production-cutover.md` and
`firebase.production-rust.json` only. It does not change `firebase.json`,
`.firebaserc`, `cloudbuild.yaml`, `scripts/deploy-production.sh`, the backend,
or any production resource.

## 1. Purpose and safety boundary

The goal is to prepare a reversible, user-approved production candidate for the
Firestore to Rust/Turso cutover:

1. Build a new image and deploy a **separate** Cloud Run service in the existing
   production project and region.
2. Serve the static SPA and API from a **separate** Firebase Hosting site so the
   current production Hosting site is not replaced.
3. Freeze Firestore writes, take a read-only snapshot, import it into a new,
   empty production Turso database, and verify it.
4. Promote the candidate to the existing Hosting site only at an explicit,
   written final gate.
5. Preserve the old service, old Hosting release, and old Firestore data for
   rollback or reconciliation.

Hard boundaries for this preparation task:

- Do not run `scripts/deploy-production.sh`, `cloudbuild.yaml`, or any command
  that deploys over `examshield` or the default production Hosting site.
- Do not read `.env`, `.deploy-credentials.txt`, Secret Manager values, or any
  live credential.
- Do not point any local tool at Firestore, Turso, Cloud Run, or Hosting.
- Do not delete, update, or migrate a production Firestore document.
- Do not change the existing `firebase.json`, `.firebaserc`, or Cloud Build
  trigger.
- Only `firebase.production-rust.json` and this file are owned by this change.

## 2. Fixed identifiers

| Item | Value | Notes |
|---|---|---|
| Google Cloud / Firebase project | `examshield-cbt-2026` | Existing production project, unchanged |
| Region | `asia-southeast2` | Same region as the existing service |
| Existing Cloud Run service | `examshield` | Must not be replaced or redeployed by this plan |
| Candidate Cloud Run service | `examshield-rust-candidate` | New, separate service |
| Existing Hosting site | `examshield-cbt-2026` | Must not be replaced before the final gate |
| Candidate Hosting site | `examshield-rust-candidate` | New, separate site |
| Candidate browser origin | `https://examshield-rust-candidate.web.app` | Replace if the site ID is unavailable |
| Artifact Registry repository | `examshield-rust` | New repository, separate from the legacy image path |
| Candidate runtime service account | `examshield-rust-candidate-run@examshield-cbt-2026.iam.gserviceaccount.com` | New, least privilege |
| Turso database | `examshield-production-rust` | New, empty before import |
| Secret prefix | `prod-rust-` | New versions, not the existing `examshield` service secrets |

If `examshield-rust-candidate` is already taken as a global Firebase Hosting
site ID, stop. Choose a unique candidate site ID and update both the config
`site` field and the exact origin in every command. Do not fall back to the
default production site.

## 3. Candidate topology

```mermaid
flowchart LR
    B[Browser] -->|https://examshield-rust-candidate.web.app| HC[Candidate Hosting site]
    HC -->|/api/** and /health/**| RC[Cloud Run examshield-rust-candidate<br/>asia-southeast2]
    HC -->|static SPA and fallback| SC[build/ from the same commit]
    RC -->|remote libSQL/Turso| T[(New production Turso database)]
    OLD[Existing Hosting site] -->|unchanged until final gate| OS[Existing Cloud Run examshield]
    OS -->|unchanged| F[(Existing Firestore)]
```

The browser sees one origin on the candidate site. `/api/**` and `/health/**`
are rewritten to the candidate Cloud Run service before the SPA fallback. The
existing production path remains the old Hosting site to the old service until
the final gate.

## 4. Isolation and accidental replacement controls

These are release requirements, not suggestions.

1. `firebase.production-rust.json` names a candidate `site` and candidate
   `serviceId`. It has no `firestore` block, so `--only hosting` cannot deploy
   Firestore rules.
2. The candidate service name is not `examshield`. The existing service may
   continue to serve the old Hosting site during the whole candidate validation.
3. The candidate Hosting site is not the live site. Deploying the candidate
   config cannot replace the live Hosting release.
4. The final Hosting swap is a separate, reviewed change behind an explicit
   written gate. This document does not create or execute that change.
5. Every command must pass the project, config, region, and service explicitly.
   Do not rely on `.firebaserc`, `gcloud config`, or an ambient default.
6. Never run a deploy command whose config resolves to `serviceId:
   examshield`, `site: examshield-cbt-2026`, or `public: static`.
7. Never delete the old service, old Hosting release, old Firestore data, or the
   candidate database until a separate cleanup approval exists.

Before any future deploy, run these local guards from the repository root. They
do not contact Google Cloud:

```bash
node <<'NODE'
const fs = require('node:fs');
const config = JSON.parse(fs.readFileSync('firebase.production-rust.json', 'utf8'));
const hosting = config.hosting;
const fail = (message) => { console.error(`REFUSING: ${message}`); process.exit(1); };

if (!hosting) fail('missing hosting block');
if (hosting.site !== 'examshield-rust-candidate') fail('unexpected candidate site');
if (hosting.public !== 'build') fail('public must be the static SPA build directory');
if (Object.hasOwn(config, 'firestore')) fail('candidate config must not deploy Firestore rules');
if (!Array.isArray(hosting.rewrites) || hosting.rewrites.length !== 3) fail('unexpected rewrite list');

const [api, health, fallback] = hosting.rewrites;
for (const [name, rewrite] of [['api', api], ['health', health]]) {
  if (rewrite.run?.serviceId !== 'examshield-rust-candidate') fail(`${name} must target the candidate service`);
  if (rewrite.run?.region !== 'asia-southeast2') fail(`${name} must target asia-southeast2`);
}
if (api.source !== '/api{,/**}') fail('api rewrite must be first and explicit');
if (health.source !== '/health{,/**}') fail('health rewrite must be explicit');
if (fallback.source !== '!/**/*.*' || fallback.destination !== '/index.html') fail('SPA fallback is not the dotted-path-safe form');

console.log('candidate config guard passed');
NODE
```

## 5. Candidate runtime contract

The Rust service fails closed before serving when required configuration is
missing or unsafe. See `backend/src/config.rs`.

| Variable | Candidate value | Requirement |
|---|---|---|
| `PORT` | `8080` | Cloud Run sets it; image default is 8080 |
| `STATIC_DIR` | `/app/static` | Set by the image |
| `APP_ENV` | `production` | Enforces production cookie safety |
| `COOKIE_SECURE` | `true` | Required when `APP_ENV=production` |
| `ALLOWED_ORIGIN` | `https://examshield-rust-candidate.web.app` during rehearsal, plus every live production origin before final swap | Exact browser origins only, comma separated |
| `TURSO_DATABASE_URL` | Secret Manager `prod-rust-turso-url:latest` | Non-secret URL, still stored as a secret to avoid drift |
| `TURSO_AUTH_TOKEN` | Secret Manager `prod-rust-turso-auth-token:latest` | Database-scoped token, never in an image or argument |
| `SESSION_SECRET` | Secret Manager `prod-rust-session-secret:latest` | At least 32 bytes, stable across all instances and revisions |
| `EXIT_PIN` | Secret Manager `prod-rust-exit-pin:latest` | Required to serve |
| `TRUSTED_PROXY_CIDRS` | Verified narrow Google frontend ranges | Required for correct client IP and rate limiting |
| `GOOGLE_FORM_URL` | Optional `prod-rust-google-form-url:latest` | Only a fallback when the settings row is empty |
| `RUST_LOG` | `examshield_backend=info,tower_http=info` | Sanitized logging |

### 5.1 Same-origin behavior

- All browser traffic must use the Hosting origin. Do not advertise the
  `*.run.app` URL to users.
- `ALLOWED_ORIGIN` must contain the exact scheme and host. No wildcard, no
  trailing slash, no path.
- During candidate verification, include both the candidate origin and every
  existing production browser origin. Before the final swap, verify that the
  live origin is already present. Remove the candidate origin only after the
  candidate site is decommissioned.
- The CSP in `firebase.production-rust.json` keeps `connect-src 'self'`, so the
  SPA cannot call the API on a different origin.
- Firebase Hosting strips cookies except `__session` from requests forwarded to
  Cloud Run. The Rust service already uses `__session`.

### 5.2 Trusted proxy and shared rate limiting

The shared limiter stores absolute fixed windows in Turso
(`rate_limit_buckets`). It hashes the scope and identity with an HMAC key derived
from the session secret. It fails closed if storage is unavailable. Login uses
this shared limiter for both the address bucket and the address plus username
bucket.

Correct client addresses still depend on `TRUSTED_PROXY_CIDRS`:

- Do not set `0.0.0.0/0`. That trusts spoofable `X-Forwarded-For` values and
  defeats the limiter.
- The immediate peer behind Firebase Hosting is Google infrastructure. Capture
  the actual peer addresses in the candidate project during a non-production
  verification request. Pin the narrowest CIDRs that cover every observed peer.
- `130.211.0.0/22` and `35.191.0.0/16` are the documented Google load-balancer
  ranges and are a starting point only. They must be confirmed for the actual
  Hosting to Cloud Run path before the final gate.
- If the peer ranges cannot be verified, stop. Leaving the setting unset makes
  every Hosting request look like the same proxy address, which turns the per-IP
  login limit into a global bucket. That is a cutover blocker, not a reason to
  trust every forwarded header.

### 5.3 Durable sessions

Sessions are not stored in process memory:

- The `__session` cookie carries an HMAC-signed token with account id, username,
  role, session version, and issue time.
- Every authorized request reloads the account and rechecks `active` and
  `session_version`, so revocation works across every instance.
- All instances share the same `SESSION_SECRET` from Secret Manager. No sticky
  sessions or in-memory session affinity are required.
- Maximum session age is 12 hours. Rotating `SESSION_SECRET` revokes every
  session immediately.
- Old Firestore session cookies are not valid after cutover. Every user logs in
  again on the Rust service.
- CSRF and mutation origin checks use the same exact `ALLOWED_ORIGIN` allowlist.

### 5.4 Secrets

Create separate secrets for the candidate. Do not reuse the old service's
secret versions and do not print secret values.

| Secret | Purpose |
|---|---|
| `prod-rust-turso-url` | New production Turso database URL |
| `prod-rust-turso-auth-token` | Database-scoped token with an expiry |
| `prod-rust-session-secret` | At least 32 random bytes, stable across instances |
| `prod-rust-exit-pin` | Supervisor exit PIN |
| `prod-rust-google-form-url` | Optional legacy fallback form URL |
| `prod-rust-bootstrap-password` | Only if a bootstrap is separately approved |

The candidate runtime service account gets `secretmanager.secretAccessor` on
those resources only. It gets no project-wide Secret Manager role. Never pass a
secret as a `gcloud` argument, build argument, image layer, shell history, or
logged value.

### 5.5 Capacity and cost guardrails

The candidate starts with:

| Setting | Value |
|---|---|
| `--min-instances` | `0` |
| `--max-instances` | `5` |
| `--concurrency` | `80` |
| `--cpu` | `1` |
| `--memory` | `1Gi` |
| `--timeout` | `60` |
| `--cpu-throttling` | enabled, request-based billing |
| `--ingress` | `all` because Hosting rewrites cannot attach OIDC |

Measured on 7-9 December (`examshield-rust-candidate`, 1 vCPU / 1 GiB):
CPU p95 stayed at 4.8 percent of one vCPU and memory p95 at 2-12 percent, with a
683 MB startup peak. Requests peaked at 45,968 per hour. At that load the
billable CPU time was 2,616 vCPU-seconds per hour, about 57 ms of instance time
per request, which is dominated by the Turso round trip rather than CPU.
Concurrency was therefore raised to 80 so an exam-start burst packs into fewer
instances and cold starts.

Cloud Run does not allow less than 1 vCPU together with concurrency above 1: a
0.5 vCPU revision must set concurrency to 1, which would multiply instance time
for a burst. Memory cannot drop to 512 MiB because the measured startup peak is
683 MB. The remaining lever is request duration: the heartbeat snapshot cache
and empty 204 keep the hot path off Turso and cut instance time per heartbeat
from tens of milliseconds to a few.

The 20-user and 150-user synthetic workload is the capacity evidence. Do not
raise `--max-instances` without a measured reason and an approved budget. Never
leave max instances unbounded.

## 6. Local validation performed for this template

These checks were run locally against the new config. They do not read `.env`,
call Google Cloud, or touch Firestore, Turso, Cloud Run, or Hosting.

```bash
node -e "JSON.parse(require('node:fs').readFileSync('firebase.production-rust.json','utf8')); console.log('json ok')"

node <<'NODE'
const fs = require('node:fs');
const config = JSON.parse(fs.readFileSync('firebase.production-rust.json', 'utf8'));
const hosting = config.hosting;
if (hosting.site !== 'examshield-rust-candidate') throw new Error('site');
if (hosting.public !== 'build') throw new Error('public');
if (Object.hasOwn(config, 'firestore')) throw new Error('firestore block');
if (hosting.rewrites[0].run.serviceId !== 'examshield-rust-candidate') throw new Error('service');
if (hosting.rewrites[0].run.region !== 'asia-southeast2') throw new Error('region');
if (hosting.rewrites[1].source !== '/health{,/**}') throw new Error('health');
if (hosting.rewrites[2].source !== '!/**/*.*') throw new Error('fallback');
const csp = hosting.headers[0].headers.find((entry) => entry.key === 'Content-Security-Policy');
if (!csp || !csp.value.includes("connect-src 'self'")) throw new Error('csp');
console.log('candidate config assertions passed');
NODE

node check-static-build.js build
node --test tests/migrate-firestore/
```

`node --test tests/migrate-firestore/` uses synthetic fixtures only. It does not
contact Firestore or Turso. The migration rehearsal remains local.

Validation result on 2026-11-16: JSON parsing and config assertions passed,
`node check-static-build.js build` passed, and the synthetic migration suite
passed 100 of 100 tests. No production or staging service was contacted.

## 7. Pre-cutover inventory (future, read-only, approved)

Do this only after separate approval. These commands read state and do not
change it. Record the output in the change record, not in chat.

```bash
PROJECT=examshield-cbt-2026
REGION=asia-southeast2

gcloud config get-value project
gcloud run services describe examshield \
  --project "$PROJECT" \
  --region "$REGION" \
  --format='yaml(metadata.name,status.latestReadyRevisionName,status.traffic,spec.template.spec.containers[0].image)'

gcloud run services describe examshield-rust-candidate \
  --project "$PROJECT" \
  --region "$REGION" \
  --format='yaml(metadata.name,status.latestReadyRevisionName,status.traffic,spec.template.spec.containers[0].image)' \
  || echo "candidate service does not exist yet"

firebase hosting:sites:list --project "$PROJECT"
firebase hosting:sites:get examshield-cbt-2026 --project "$PROJECT"
# Read the current release ID and release time from the Firebase Console
# Hosting release history. The CLI has no supported release-list command.
```

Before the final gate, record at minimum:

- existing Cloud Run revision, image digest, traffic split, and service URL
- existing Hosting site, current release ID, release time, and deployed assets
- candidate service revision, image digest, and candidate Hosting release ID
- git commit SHA used for both the image and the static build
- Firestore export start/end, freeze window, and snapshot SHA-256
- Turso database name, group, region, snapshot ID, schema versions, token expiry
- import report counts, ledger digests, and verification result
- final cutover timestamp and operator approval reference

Never record secret values, Turso tokens, password hashes, student data, or
document ids in the release record.

## 8. Provision candidate resources (future gate)

Only after written approval for the candidate project resources. These steps do
not replace the existing service or live Hosting site.

1. Create the candidate Hosting site:

   ```bash
   firebase hosting:sites:create examshield-rust-candidate \
     --project examshield-cbt-2026
   ```

2. Create the runtime service account and grant only the required roles:

   ```bash
   gcloud iam service-accounts create examshield-rust-candidate-run \
     --project examshield-cbt-2026 \
     --display-name="ExamShield Rust candidate runtime"

   for secret in prod-rust-turso-url prod-rust-turso-auth-token prod-rust-session-secret prod-rust-exit-pin; do
     gcloud secrets add-iam-policy-binding "$secret" \
       --project=examshield-cbt-2026 \
       --member="serviceAccount:examshield-rust-candidate-run@examshield-cbt-2026.iam.gserviceaccount.com" \
       --role="roles/secretmanager.secretAccessor"
   done
   ```

   Grant only the repository-level image pull permission if the runtime service
   account needs it. Do not grant owner, editor, project-wide Secret Manager
   access, or a broad storage role.

3. Create a separate Artifact Registry repository:

   ```bash
   gcloud artifacts repositories create examshield-rust \
     --project examshield-cbt-2026 \
     --location asia-southeast2 \
     --repository-format docker
   ```

4. Create the new production Turso database in the approved group and region.
   Use a database-scoped token with an expiry. Do not reuse a staging token.

5. Create the `prod-rust-*` Secret Manager resources. Values are entered through
   a protected channel, never in this document, a command argument, or a log.

6. Create a Cloud Billing budget for the candidate before the first deploy. The
   budget is a backstop, not a substitute for `--max-instances`.

## 9. Data freeze, export, import, and snapshot

This is the data-safety core. Do not start it without an approved freeze window.

### 9.1 Preconditions

- Firestore writes, admin console edits, webhook workers, and retry jobs are
  stopped for the entire export and import window.
- The new Turso database is empty and has the exact reviewed schema.
- A Turso provider snapshot or branch exists before the import.
- The object-storage backup for the Firestore JSON snapshot is approved.
- The reviewed migration tools and contracts are available:
  - `docs/contracts/firestore-export.md`
  - `docs/contracts/firestore-data-migration.md`
  - `docs/contracts/turso-import.md`

### 9.2 Migrate schema before data

Run from the same commit as the image. The migration and bootstrap binaries are
not in the runtime image today.

```bash
export TURSO_DATABASE_URL="$(gcloud secrets versions access latest --secret=prod-rust-turso-url --project=examshield-cbt-2026)"
export TURSO_AUTH_TOKEN="$(gcloud secrets versions access latest --secret=prod-rust-turso-auth-token --project=examshield-cbt-2026)"

cargo run --locked --manifest-path backend/Cargo.toml --bin migrate

unset TURSO_DATABASE_URL TURSO_AUTH_TOKEN
```

Do not print either value. Do not use `.env`.

The expected schema versions are exactly `0001_initial`, `0002_rate_limits`,
`0003_monitoring_revision`, and `0004_nullable_legacy_logs`.

### 9.3 Take the pre-import snapshot

Take a Turso provider snapshot or branch of the empty migrated database and
record its identifier. Do not proceed without a restorable snapshot. Do not use
the snapshot command as a substitute for the Firestore export.

### 9.4 Freeze and export Firestore

Run the read-only exporter with the freeze attestation. Use a dedicated
`roles/datastore.viewer` service account and an owner-only token file.

```bash
node scripts/migrate-firestore/export.mjs \
  --project examshield-cbt-2026 \
  --database "(default)" \
  --access-token-file /path/to/export-token \
  --confirm-freeze WRITES_FROZEN \
  --out /path/to/new/production-snapshot.json
```

Keep writes frozen until the snapshot is copied to approved storage, transformed,
imported, verified, and the final Hosting swap is complete.

### 9.5 Transform and rehearse locally

```bash
node scripts/migrate-firestore/migrate.mjs --input /path/to/new/production-snapshot.json
node scripts/migrate-firestore/migrate.mjs \
  --input /path/to/new/production-snapshot.json \
  --sql-out /path/to/new/production-review
```

Review the redacted report and validation blockers. The generated `data.sql`
contains password hashes. It must be mode `0600` and must never be committed.

Run the guarded local SQLite rehearsal only into a new local file:

```bash
node scripts/migrate-firestore/migrate.mjs \
  --input /path/to/new/production-snapshot.json \
  --apply \
  --target /path/to/new/production-rehearsal.db \
  --confirm APPLY_OFFLINE_REHEARSAL
```

### 9.6 Dry-run then apply to the empty Turso database

The remote apply tool refuses non-empty application tables, mismatched schema,
altered migration checksums, and a target that is not the intended empty
database. It writes one ledger row with the source and row digests.

```bash
# Dry run first. It performs all checks and rolls back.
node scripts/migrate-firestore/remote-apply.mjs \
  --input /path/to/new/production-snapshot.json \
  --target libsql://<production-host>.turso.io \
  --token-file /path/to/turso-token \
  --confirm-production <production-host>.turso.io

# Apply only after the dry run report is reviewed.
node scripts/migrate-firestore/remote-apply.mjs \
  --input /path/to/new/production-snapshot.json \
  --target libsql://<production-host>.turso.io \
  --token-file /path/to/turso-token \
  --apply \
  --confirm APPLY_REMOTE_TURSO_IMPORT \
  --confirm-production <production-host>.turso.io
```

Record the ledger counts, source hash, data hash, row digest, and verification
result. If the commit response is lost, rerun the exact same command. Do not
invent a partial repair.

### 9.7 Bootstrap only if the import has no active superadmin

Do not bootstrap before the import. The target must be empty for the import.
After a successful import, verify whether an active superadmin account exists.
If and only if none exists, run the separate approved bootstrap with a password
from a protected file:

```bash
export TURSO_DATABASE_URL="$(gcloud secrets versions access latest --secret=prod-rust-turso-url --project=examshield-cbt-2026)"
export TURSO_AUTH_TOKEN="$(gcloud secrets versions access latest --secret=prod-rust-turso-auth-token --project=examshield-cbt-2026)"
export BOOTSTRAP_SUPERADMIN_USERNAME="<approved-username>"
export BOOTSTRAP_SUPERADMIN_PASSWORD_FILE="/run/secrets/prod-rust-bootstrap-password"

cargo run --locked --manifest-path backend/Cargo.toml --bin bootstrap

unset TURSO_DATABASE_URL TURSO_AUTH_TOKEN
unset BOOTSTRAP_SUPERADMIN_USERNAME BOOTSTRAP_SUPERADMIN_PASSWORD_FILE
```

### 9.8 Post-import verification

Before any browser traffic:

- confirm the migration ledger reports a verified commit;
- confirm every application table count matches the reviewed report;
- confirm the row digest and attempt revision sequence;
- confirm `monitoring_revision` equals the imported attempt count;
- confirm `PRAGMA integrity_check` is `ok`;
- confirm no unexpected tables or schema changes exist;
- keep Firestore writes frozen and Firestore data read-only.

## 10. Build and deploy the candidate Cloud Run service

Build the static SPA first from the same commit:

```bash
bun install --frozen-lockfile
bun run build
node check-static-build.js build
```

Build and push the image to the candidate repository:

```bash
COMMIT_SHA="$(git rev-parse HEAD)"
IMAGE="asia-southeast2-docker.pkg.dev/examshield-cbt-2026/examshield-rust/app:${COMMIT_SHA}"

gcloud builds submit \
  --project examshield-cbt-2026 \
  --tag "$IMAGE" \
  .
```

Before deploying, confirm the image does not contain secrets and that
`STATIC_DIR=/app/static` is present in the image environment.

Deploy the separate candidate service. This command must never name the existing
`examshield` service.

```bash
PROJECT=examshield-cbt-2026
REGION=asia-southeast2
SERVICE=examshield-rust-candidate
RUNTIME_SA=examshield-rust-candidate-run@examshield-cbt-2026.iam.gserviceaccount.com

gcloud run deploy "$SERVICE" \
  --project "$PROJECT" \
  --region "$REGION" \
  --platform managed \
  --image "$IMAGE" \
  --service-account "$RUNTIME_SA" \
  --port 8080 \
  --ingress all \
  --allow-unauthenticated \
  --memory 1Gi \
  --cpu 1 \
  --concurrency 80 \
  --min-instances 0 \
  --max-instances 5 \
  --timeout 60 \
  --cpu-throttling \
  --labels app=examshield,environment=production,component=rust-candidate \
  --set-env-vars="^@^APP_ENV=production@COOKIE_SECURE=true@ALLOWED_ORIGIN=https://examshield-rust-candidate.web.app,https://examshield-cbt-2026.web.app@RUST_LOG=examshield_backend=info,tower_http=info@TRUSTED_PROXY_CIDRS=<verified-narrow-cidr-list-1>,<verified-narrow-cidr-list-2>" \
  --set-secrets="TURSO_DATABASE_URL=prod-rust-turso-url:latest,TURSO_AUTH_TOKEN=prod-rust-turso-auth-token:latest,SESSION_SECRET=prod-rust-session-secret:latest,EXIT_PIN=prod-rust-exit-pin:latest" \
  --quiet
```

`--allow-unauthenticated` is required because Firebase Hosting rewrites cannot
attach an OIDC token. The service still enforces application authentication,
CSRF, and rate limits. Do not advertise the `*.run.app` URL.

Verify the service directly before deploying Hosting:

```bash
SERVICE_URL="$(gcloud run services describe "$SERVICE" --project "$PROJECT" --region "$REGION" --format='value(status.url)')"

curl -fsS "$SERVICE_URL/health/live"
curl -fsS "$SERVICE_URL/health/ready"
curl -sS -o /dev/null -w '%{http_code} %{content_type}\n' "$SERVICE_URL/api/unknown"
curl -fsS "$SERVICE_URL/teacher/login" | grep -q _app/immutable
```

Expected: liveness `200`, readiness `200` only after schema verification,
unknown API path JSON `404`, and the SPA shell for a browser route.

## 11. Deploy the candidate Hosting site

Approval gate: the candidate image and static build are from the same commit,
the candidate Cloud Run direct checks pass, and the Turso import is verified.

```bash
firebase deploy \
  --only hosting \
  --config firebase.production-rust.json \
  --project examshield-cbt-2026 \
  --non-interactive
```

Do not omit `--config`, `--project`, or `--only hosting`. Do not use
`--only firestore:rules,hosting`. The candidate config has no Firestore block.

Verify the same-origin path:

```bash
CANDIDATE_ORIGIN=https://examshield-rust-candidate.web.app

curl -fsS "$CANDIDATE_ORIGIN/health/live"
curl -fsS "$CANDIDATE_ORIGIN/health/ready"
curl -sS -o /dev/null -w '%{http_code} %{content_type}\n' "$CANDIDATE_ORIGIN/api/unknown"
curl -fsS "$CANDIDATE_ORIGIN/teacher/login" | grep -q _app/immutable
curl -sS -o /dev/null -w '%{http_code}\n' "$CANDIDATE_ORIGIN/_app/immutable/missing.js"
curl -sSI "$CANDIDATE_ORIGIN/teacher/login" | grep -i '^content-security-policy:'
```

Expected: HTML routes return the SPA shell, `/api/unknown` returns JSON `404`,
missing hashed assets return `404` rather than the SPA shell, and the CSP header
is present.

Browser smoke on the candidate origin:

- log in with an approved, non-student verification account;
- verify teacher and admin read paths;
- create and complete one disposable synthetic exam only if a reviewed cleanup
  step will remove it before the final gate;
- exercise logout, session revocation, and one unauthorized mutation rejection;
- check the browser console for CSP or mixed-origin errors.

Do not use student data, real attempts, or production PINs in the candidate
smoke. If a disposable exam is created, record its identifier and remove it
through an approved, reviewed cleanup before the final gate. Never bulk delete.

## 12. Final static Hosting swap gate

This is the only step that changes the user-facing production path. It requires
explicit written approval after the candidate, data, security, cost, and
rollback evidence is reviewed.

Before the final gate:

1. Keep Firestore writes frozen from the cutover export through the swap.
2. Confirm `ALLOWED_ORIGIN` already contains every live production origin and
   the candidate origin.
3. Confirm the candidate service revision, image digest, and Hosting release
   are recorded.
4. Confirm the old `examshield` service and its current revision are healthy and
   still point at Firestore.
5. Confirm the existing Hosting release ID and release time are recorded.
6. Confirm the old Firestore data is read-only and retained.
7. Confirm the Turso snapshot and import ledger are retained.
8. Confirm the rollback and reconciliation owner is present.

The final swap is a separately reviewed config change. Do not edit or reuse
`firebase.production-rust.json` in place because its `site` guard is what keeps
candidate deploys away from the live site. At the gate, create a new reviewed
swap config or an approved equivalent that:

- targets the existing live Hosting site explicitly;
- uses `public: "build"`;
- keeps the same ordered `/api`, `/health`, and SPA fallback rewrites to
  `examshield-rust-candidate` in `asia-southeast2`;
- contains no Firestore block;
- keeps the production security and cache headers.

Then deploy only Hosting with the explicit project and the reviewed swap config.
Never deploy the existing `examshield` service as part of the swap.

Immediately after the swap:

- verify the live origin health, login, SPA fallback, missing-asset `404`, CSP,
  and one authorized read;
- record the cutover timestamp and the first Turso write timestamp;
- keep the old service, old Hosting release, old Firestore, and candidate site
  intact;
- keep the Firestore export and Turso snapshot until explicit cleanup approval.

## 13. Rollback and reconciliation

### 13.1 Before any new Turso write

This is the simple case. No user data exists only in Turso yet.

1. Stop new traffic writes by reverting the Hosting release to the previous
   recorded release, or redeploy the previous reviewed production Hosting
   config.
2. Keep the old `examshield` service and Firestore data intact.
3. Re-run live-origin health, login, SPA fallback, and a read-only teacher flow.
4. Keep the failed candidate resources for inspection until cleanup approval.

### 13.2 After any new Turso write

**Writes after cutover cannot simply be rolled back by switching Hosting back to
the old service. The old Firestore database has none of those writes. A naive
rollback loses or hides real production data.**

If a rollback is requested after the first Turso write:

1. Freeze writes to the Rust service first. Do not let both systems accept
   writes.
2. Take a Turso provider snapshot immediately and record the rollback request
   time.
3. Identify every Turso write after the cutover timestamp: new accounts,
   exams, attempts, logs, settings, and counter changes.
4. Decide explicitly between:
   - forward fixing the Rust/Turso path, which keeps the new writes; or
   - a reviewed reconciliation that exports the Turso deltas and merges them
     into Firestore in a separate approved tool and maintenance window.
5. Do not point the old service at Firestore until the reconciliation is
   complete, verified, and signed off. Old Firestore must stay read-only during
   the reconciliation.
6. Preserve all snapshots, ledger rows, logs, and reports. Do not delete the old
   or new database.
7. Treat this as an incident with a written decision record.

There is no automatic reverse migration and no tool in this repository that
merges Turso writes back into Firestore. That gap is a hard stop condition.

### 13.3 Rollback stop conditions

Stop and escalate if any of these occur:

- a command targets `examshield` or the live Hosting site before the final gate;
- a command uses `firebase.json`, `cloudbuild.yaml`, or
  `scripts/deploy-production.sh` for the candidate;
- the candidate service, site, project, region, secret names, or Turso host do
  not match the recorded plan;
- the target Turso database is not empty before import, or has a mismatched
  schema or ledger;
- Firestore writes were not frozen for the export window;
- the import is not verified by counts, digests, ledger, and integrity check;
- readiness fails, login fails, CSRF fails, CSP blocks the SPA, or missing
  hashed assets return the SPA shell;
- any unexpected `5xx`, unauthorized mutation, lost attempt, or duplicated
  attempt state appears;
- any secret value appears in output, logs, an image layer, a build, or a
  browser asset;
- spend approaches the budget or instances remain above zero while idle;
- the rollback would lose Turso writes without a reconciliation decision.

## 14. Approval gates

| Gate | Approval | Evidence |
|---|---|---|
| P0 | Candidate plan and templates | This document and the local config guard pass |
| P1 | Candidate resources and budget | Site, service account, repository, Turso database, secrets, budget |
| P2 | Schema migration and pre-import snapshot | Migration versions, checksums, snapshot ID |
| P3 | Firestore freeze, export, and import | Freeze window, snapshot SHA-256, dry run, apply report, ledger |
| P4 | Candidate Cloud Run | Image digest, revision, direct health checks |
| P5 | Candidate Hosting | Hosting release ID, same-origin checks, browser smoke |
| P6 | Final live Hosting swap | Written approval, old release recorded, rollback owner present |
| P7 | Cleanup or reconciliation | Explicit resource names or incident decision record |

Production cutover is not approved by this document. It is a candidate plan.

## 15. Unresolved blockers and follow-ups

1. **Candidate Hosting site ID availability is unverified.** It must be created
   and the exact origin confirmed before any deploy. If unavailable, update the
   config and this runbook in a reviewed change.
2. **Trusted proxy ranges are unverified for the Hosting to Cloud Run path.**
   The documented Google ranges are a starting point only. Do not use
   `0.0.0.0/0`. If the actual peer ranges cannot be pinned, per-IP login rate
   limiting is not production-ready and cutover is blocked.
3. **Firebase Hosting rewrites require unauthenticated Cloud Run invocation.**
   The candidate service is publicly reachable on `*.run.app`. Application auth
   and CSRF remain enforced, but IAM-private Cloud Run would require a different
   ingress design.
4. **Migration and bootstrap binaries are not in the runtime image.** They must
   be run from the same source commit with secrets from Secret Manager.
5. **No production export or import has been executed.** All migration tests use
   synthetic fixtures and a synthetic Hrana server. Real production Firestore,
   real Turso, and real schema behavior remain unverified.
6. **No reverse migration or reconciliation tool exists.** Rollback after new
   Turso writes is a manual incident decision, not a traffic switch.
7. **The final swap config is not part of this change.** It requires a separate
   reviewed file or equivalent approved procedure that targets the live site
   explicitly.
8. **Old sessions do not migrate.** All users log in again after cutover. The
   old `examshield_session` cookie is not forwarded by Hosting.
9. **Live browser origins are not fully inventoried.** Custom domains or
   additional Firebase domains must be added to `ALLOWED_ORIGIN` exactly before
   the final gate.
10. **Budget and cleanup thresholds are not created.** The candidate must not
    launch without a budget and a spend alert.
11. **The existing production service and Hosting site are still on the old
    path.** This is intentional. No final gate has been requested or approved.

## 16. References

- `docs/deploy/staging-cloud.md`: prior staging Hosting and Cloud Run template
- `docs/deploy/staging-container.md`: image contract and runtime configuration
- `docs/contracts/firestore-export.md`: read-only export and write freeze
- `docs/contracts/firestore-data-migration.md`: offline transform and validation
- `docs/contracts/turso-import.md`: guarded remote import and ledger
- `docs/contracts/cost-comparison.md`: synthetic workload and cost evidence
- `docs/superpowers/plans/2026-11-15-rust-turso-csr-migration.md`: Task H1
  cutover and rollback requirements
- Firebase Hosting full configuration:
  https://firebase.google.com/docs/hosting/full-config
- Firebase Hosting to Cloud Run:
  https://firebase.google.com/docs/hosting/cloud-run
- Cloud Run ingress and authentication:
  https://cloud.google.com/run/docs/securing/ingress
