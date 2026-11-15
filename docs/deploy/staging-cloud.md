# Staging: Firebase Hosting SPA plus Singapore Cloud Run API

Status: **template and runbook only. Nothing in this document has been
deployed.** No production Firebase configuration, Cloud Run service,
Firestore data, Secret Manager version, Turso database, or `.env` file is read,
changed, or provisioned by this task.

This document owns `firebase.staging.json`, `cloudbuild.staging.yaml`, and
itself. The existing production `firebase.json`, `.firebaserc`,
`cloudbuild.yaml`, `Dockerfile`, and all backend source are intentionally
untouched.

## 1. Topology

```mermaid
flowchart LR
    B[Browser] -->|https://STAGING_SITE| H[Firebase Hosting]
    H -->|/api/** and /health/**| R[Cloud Run examshield-staging, asia-southeast1]
    H -->|static files, SPA fallback| S[build/ SPA assets]
    R -->|remote libSQL/Turso| T[(Turso staging, aws-ap-southeast-1)]
```

- The browser sees **one origin**: the Firebase Hosting staging site.
- `/api/**` and `/health/**` are rewritten to Cloud Run **before** the SPA
  fallback. The fallback serves `/index.html` only for extensionless routes.
- The static SPA and the Rust API are deployed separately but must be built
  from the same commit and recorded as a pair.
- Turso is remote and Singapore-local. There is no local file database and no
  browser-to-Turso access.

## 2. Isolation rules

These are prerequisites, not suggestions.

1. Use a **dedicated staging Google Cloud/Firebase project**, for example
   `examshield-staging-<unique>`. Never reuse `examshield-cbt-2026`.
2. Use a dedicated Firebase Hosting site, Cloud Run service
   (`examshield-staging`), Artifact Registry repository, runtime service
   account, CI service account, and Secret Manager secrets.
3. Use a dedicated Turso group and database in `aws-ap-southeast-1`
   (Singapore) with a database-scoped token. Do not use an organization or
   group token.
4. Do not copy Firestore accounts, exams, attempts, settings, logs, secrets, or
   production data into staging. Staging starts empty and synthetic.
5. Do not deploy Firestore rules, Functions, or the production service from
   the staging configuration. `firebase.staging.json` contains only a
   `hosting` block.
6. Every command must pass `--project "$STAGING_PROJECT"` explicitly. Do not
   rely on `.firebaserc`, `gcloud config`, or an ambient default project.
7. Production cutover, production Turso creation, and production data
   migration are **out of scope** and need separate written approval.

## 3. Files and behavior

| File | Purpose | Invocation |
|---|---|---|
| `firebase.staging.json` | Staging-only Hosting config: static `build/`, ordered `/api` and `/health` rewrites, SPA fallback, security headers, cache headers | `firebase deploy --only hosting --config firebase.staging.json --project "$STAGING_PROJECT"` |
| `cloudbuild.staging.yaml` | Staging-only image build, push, and Cloud Run deploy, with a production-project guard | `gcloud builds submit --config cloudbuild.staging.yaml --project "$STAGING_PROJECT"` |
| `docs/deploy/staging-cloud.md` | This runbook | Read only |

Keep `firebase.staging.json` at the repository root. The Firebase CLI resolves
the Hosting `public` path relative to the directory containing the config file.
Moving the config without changing `public` would deploy the wrong directory.

### 3.1 Rewrite order

The order in `firebase.staging.json` is deliberate:

1. `"/api{,/**}"` to Cloud Run. The `run` block names
   `examshield-staging` in `asia-southeast1`.
2. `"/health{,/**}"` to the same Cloud Run service.
3. `"!/**/*.*"` to `/index.html`.

Firebase Hosting serves exact-match static files before rewrites. Because of
that, `index.html`, `favicon.png`, `robots.txt`, and all hashed
`_app/immutable/**` files are served directly. The negative fallback means a
missing file with a dotted extension, such as
`/_app/immutable/missing.js`, is **not** replaced by the SPA shell. It should
return 404 instead of a 200 HTML response that the browser then fails to
execute. Verify this behavior after every Hosting config change.

If a future SvelteKit route legitimately contains a dot in its final path
segment, change the fallback deliberately and record the tradeoff. Do not
blindly replace it with `"source": "**"`.

### 3.2 Headers and cookies

The staging config mirrors the legacy CSP in `src/hooks.server.js`:

- `default-src 'self' blob:`
- `script-src 'self' 'unsafe-inline'`
- `style-src 'self' 'unsafe-inline' https://cdnjs.cloudflare.com`
- `font-src 'self' data: https://cdnjs.cloudflare.com`
- `img-src 'self' data: blob:`
- `frame-src https://docs.google.com https://forms.gle`
- `connect-src 'self'`
- `object-src 'none'`, `base-uri 'self'`, `form-action 'self'`,
  `frame-ancestors 'none'`, `upgrade-insecure-requests`

It also sets HSTS, `X-Content-Type-Options`, `X-Frame-Options`,
`Referrer-Policy`, and `Permissions-Policy`. The CSP is intentionally the same
policy the application used before the static split. Verify the Font Awesome
stylesheet and the Google Forms iframe after deployment before treating the
staging deployment as usable.

Firebase Hosting strips all cookies except `__session` from requests forwarded
to Cloud Run. The Rust service already uses `__session` as its session cookie,
so the login path works. The legacy `examshield_session` cookie does not pass
through Hosting. This is acceptable because staging starts with no sessions
and every user logs in fresh.

Firebase Hosting does not cache Cloud Run responses by default. The config
also sets `Cache-Control: no-store` for `/api/**`. Do not add CDN caching for
authenticated API responses.

### 3.3 Cache headers

- `/_app/immutable/**`: one year, immutable. SvelteKit hashes these filenames.
- `/index.html` and extensionless SPA routes: no-cache/no-store, so a new
  deploy is visible on reload.
- `/api/**`: no-store.

## 4. Exact prerequisites

Do not start until every item is true.

### 4.1 Accounts, projects, and billing

- [ ] A dedicated staging Google Cloud project exists and is linked to a
      billing account.
- [ ] The staging project is not `examshield-cbt-2026`.
- [ ] A Cloud Billing budget exists for the staging project before the first
      deploy. See section 8.
- [ ] Firebase is enabled for the staging project and a Hosting site exists.
      The default site is `https://<staging-project>.web.app`. If the site has
      a custom site ID, set `hosting.site` in `firebase.staging.json` before
      deploying.
- [ ] Required APIs are enabled: Cloud Run, Cloud Build, Artifact Registry,
      Secret Manager, Firebase Hosting, IAM, Cloud Logging, Cloud Monitoring,
      and Cloud Billing Budgets.

### 4.2 Cloud Run and Artifact Registry

- [ ] Artifact Registry Docker repository `examshield-staging` exists in
      `asia-southeast1`.
- [ ] Runtime service account
      `examshield-staging-run@<staging-project>.iam.gserviceaccount.com`
      exists.
- [ ] CI service account or user running Cloud Build can deploy Cloud Run,
      act as the runtime service account, push to Artifact Registry, and read
      secret metadata.
- [ ] Cloud Run service `examshield-staging` does not already exist in the
      production project. If a service with that name exists in the staging
      project, confirm its current revision and traffic before deploying.

### 4.3 Secret Manager

Create these secrets in the **staging project** only, each with a reviewed
version. Values are never stored in this repository, build arguments, command
arguments, image layers, or `firebase.staging.json`.

| Secret ID | Runtime environment variable | Notes |
|---|---|---|
| `staging-turso-url` | `TURSO_DATABASE_URL` | Staging-only libSQL URL from `turso db show` |
| `staging-turso-auth-token` | `TURSO_AUTH_TOKEN` | Database-scoped token with an expiry |
| `staging-session-secret` | `SESSION_SECRET` | At least 32 random bytes |
| `staging-exit-pin` | `EXIT_PIN` | Staging-only supervisor PIN |

The runtime service account needs `roles/secretmanager.secretAccessor` on
these four secrets only. The Cloud Build identity needs enough permission to
reference them during deploy, not to read their values into build logs.

### 4.4 Turso

- [ ] A dedicated Turso group exists at `aws-ap-southeast-1` (Singapore).
- [ ] A dedicated database `examshield-staging` exists in that group.
- [ ] A database-scoped read/write token exists with an expiry. Do not use an
      organization or group token.
- [ ] The database is empty, or contains only synthetic staging data.
- [ ] The database has a size limit or plan limit appropriate to staging.
- [ ] No production Turso database, token, or replica is referenced.

### 4.5 Tooling

- [ ] Node.js 22 or newer, `bun`, and `npm`.
- [ ] Docker, for the image build.
- [ ] Rust 1.94.1 and Cargo, matching `backend/rust-toolchain.toml`.
- [ ] `gcloud` CLI and `firebase-tools`.
- [ ] Turso CLI, authenticated to the staging organization only.
- [ ] A clean checkout of the commit being deployed.

### 4.6 Known implementation gaps that block a fully self-contained deploy

These are facts about the current tree, not deployment choices.

1. **The image does not contain the migration or bootstrap binaries.**
   `Dockerfile` builds only `--bin examshield-backend`. `backend/src/bin/migrate.rs`
   and `backend/src/bin/bootstrap.rs` exist, but they are not copied into the
   runtime image. Run them from source at the same commit, or add a separately
   reviewed image target. Do not assume `docker run .../examshield-backend`
   can migrate or bootstrap.
2. **Hosting rewrites require public Cloud Run invocation.** Firebase Hosting
   cannot attach an OIDC token to Cloud Run. The official Firebase Hosting to
   Cloud Run integration instructs you to allow unauthenticated invocations.
   Therefore "private staging" means: dedicated project, synthetic data, no
   production secrets, no production database, application-level auth. It does
   not mean Cloud Run IAM blocks all callers. If IAM-private Cloud Run is a
   hard requirement, this same-origin Hosting rewrite design is blocked and
   needs a different ingress design, such as an external load balancer with
   IAP, reviewed separately.
3. **Shared rate limiting is not solved.** `TRUSTED_PROXY_CIDRS` is
   intentionally not set by the staging template. Setting it to
   `0.0.0.0/0` would trust spoofable forwarded headers. The existing limiter is
   per instance. This is acceptable only for staging and remains a production
   cutover gate in the approved spec.
4. **The load-test driver and acceptance matrix from Phase G2/G3 are separate
   work.** This runbook does not claim them as complete.
5. **Turso client transaction semantics against the actual hosted Singapore
   database remain a prerequisite from the spec.** Do not treat a successful
   staging HTTP smoke test as proof of transactional correctness.

## 5. Local validation before any cloud action

Run from the repository root. These commands do not read `.env`, call Google
Cloud, or touch Turso.

```bash
# 1. Parse and assert the Hosting config shape and rewrite order.
node --input-type=module -e '
  import { readFileSync } from "node:fs";
  const c = JSON.parse(readFileSync("firebase.staging.json", "utf8"));
  const h = c.hosting;
  if (!h) throw new Error("missing hosting block");
  if (h.public !== "build") throw new Error("public must be build");
  if (c.firestore) throw new Error("staging config must not deploy Firestore");
  const [first, second, fallback] = h.rewrites ?? [];
  if (first?.source !== "/api{,/**}") throw new Error("API rewrite must be first");
  if (first?.run?.serviceId !== "examshield-staging") throw new Error("wrong service");
  if (first?.run?.region !== "asia-southeast1") throw new Error("wrong region");
  if (second?.source !== "/health{,/**}") throw new Error("health rewrite must be second");
  if (fallback?.destination !== "/index.html") throw new Error("missing SPA fallback");
  const csp = h.headers?.find((x) => x.source === "**")?.headers
    ?.find((x) => x.key === "Content-Security-Policy")?.value;
  if (!csp?.includes("frame-src https://docs.google.com https://forms.gle")) {
    throw new Error("CSP must allow Google Forms");
  }
  console.log("firebase.staging.json: shape and rewrite order OK");
'

# 2. Parse the Cloud Build YAML.
python3 -c '
import yaml
with open("cloudbuild.staging.yaml", encoding="utf-8") as f:
    c = yaml.safe_load(f)
ids = [s["id"] for s in c["steps"]]
assert ids[0] == "guard-staging-only", ids
assert c["substitutions"]["_SERVICE"] == "examshield-staging"
assert c["substitutions"]["_REGION"] == "asia-southeast1"
assert c["substitutions"]["_SECRET_PREFIX"] == "staging"
print("cloudbuild.staging.yaml: YAML and staging guard order OK")
'

# 3. Validate the existing static build output without rebuilding or reading .env.
node check-static-build.js build

# 4. Confirm the production config is untouched.
git diff --exit-code -- firebase.json .firebaserc cloudbuild.yaml

# 5. Confirm the staging templates contain no obvious secret values.
git grep -nE '(TURSO_AUTH_TOKEN|SESSION_SECRET|EXIT_PIN)[[:space:]]*=[[:space:]]*[^$<{]' \
  -- firebase.staging.json cloudbuild.staging.yaml docs/deploy/staging-cloud.md || true
```

Optional Hosting emulator check, which parses the config without deploying and
serves `build/` locally. Cloud Run rewrites are not executed by the emulator:

```bash
npx --yes firebase-tools@latest emulators:start \
  --only hosting \
  --config firebase.staging.json \
  --project demo-examshield-staging
```

Then, in another terminal:

```bash
curl -fsS http://127.0.0.1:5000/teacher/login | grep -q _app/immutable
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:5000/_app/immutable/missing.js
```

The second command should return 404. If it returns 200 with `index.html`, the
negative fallback is not behaving as intended and must be fixed before deploy.

### 5.1 Local validation performed for this template

On 2026-11-15, without reading `.env` and without any cloud account access:

| Check | Result |
|---|---|
| `firebase.staging.json` JSON parse, rewrite order, service, region, CSP | Passed |
| `cloudbuild.staging.yaml` YAML parse, guard first, cost caps, secret refs | Passed |
| `node check-static-build.js build` | Passed |
| `git diff --exit-code -- firebase.json .firebaserc cloudbuild.yaml` | Production configs unchanged |
| Hosting emulator `GET /teacher/login` | 200 `text/html`, SPA shell |
| Hosting emulator `GET /_app/immutable/missing.js` | 404, not the SPA shell |
| Hosting emulator existing immutable asset | 200 with one-year immutable cache header |
| Hosting emulator `/teacher/login` headers | CSP, `nosniff`, `X-Frame-Options`, no-store present |
| Hosting emulator `/api/unknown` and `/health/live` | Rewrites triggered; emulator returned 500 because it cannot resolve Cloud Run without authentication. Expected locally, not a config failure. |

The emulator result confirms rewrite order and static routing. It does not
confirm Cloud Run availability, Hosting-to-Cloud-Run proxying, cookie
forwarding, or the live CSP behavior. Those require the approved staging
deploy and the checks in section 6.11.

## 6. Provisioning order, not executed

Every block below is a template. It requires explicit owner approval and a
staging project. Do not paste production values. Do not enable shell tracing
(`set -x`) while secrets are in the environment.

### 6.1 Set non-secret shell variables

```bash
export STAGING_PROJECT="<dedicated-staging-project-id>"
export STAGING_REGION="asia-southeast1"
export STAGING_SERVICE="examshield-staging"
export STAGING_SITE="<staging-hosting-site-id>"
export STAGING_ORIGIN="https://${STAGING_SITE}.web.app"
export TURSO_GROUP="examshield-staging"
export TURSO_DB="examshield-staging"
umask 077

test "$STAGING_PROJECT" != "examshield-cbt-2026"
test -n "$STAGING_ORIGIN"
```

### 6.2 Enable APIs and create the Artifact Registry repository

```bash
gcloud services enable \
  run.googleapis.com \
  cloudbuild.googleapis.com \
  artifactregistry.googleapis.com \
  secretmanager.googleapis.com \
  firebasehosting.googleapis.com \
  iam.googleapis.com \
  logging.googleapis.com \
  monitoring.googleapis.com \
  billingbudgets.googleapis.com \
  --project "$STAGING_PROJECT"

gcloud artifacts repositories create examshield-staging \
  --repository-format=docker \
  --location="$STAGING_REGION" \
  --project "$STAGING_PROJECT"
```

### 6.3 Service accounts and least-privilege IAM

```bash
gcloud iam service-accounts create examshield-staging-run \
  --display-name="ExamShield staging runtime" \
  --project "$STAGING_PROJECT"

gcloud iam service-accounts create examshield-staging-cicd \
  --display-name="ExamShield staging CI" \
  --project "$STAGING_PROJECT"
```

Grant the runtime service account `roles/secretmanager.secretAccessor` on the
four staging secrets only. Grant the CI identity the minimum needed for
Artifact Registry push, Cloud Run deploy, and acting as the runtime service
account. Do not grant project-wide Secret Manager access.

```bash
RUNTIME_SA="examshield-staging-run@${STAGING_PROJECT}.iam.gserviceaccount.com"
CICD_SA="examshield-staging-cicd@${STAGING_PROJECT}.iam.gserviceaccount.com"

for secret in \
  staging-turso-url \
  staging-turso-auth-token \
  staging-session-secret \
  staging-exit-pin
do
  gcloud secrets add-iam-policy-binding "$secret" \
    --member="serviceAccount:${RUNTIME_SA}" \
    --role="roles/secretmanager.secretAccessor" \
    --project "$STAGING_PROJECT"
done

for role in \
  roles/cloudbuild.builds.builder \
  roles/run.admin \
  roles/artifactregistry.writer \
  roles/logging.logWriter \
  roles/secretmanager.viewer
do
  gcloud projects add-iam-policy-binding "$STAGING_PROJECT" \
    --member="serviceAccount:${CICD_SA}" \
    --role="$role"
done

gcloud iam service-accounts add-iam-policy-binding "$RUNTIME_SA" \
  --member="serviceAccount:${CICD_SA}" \
  --role="roles/iam.serviceAccountUser" \
  --project "$STAGING_PROJECT"
```

If Cloud Build runs as this CI service account, add
`--service-account="$CICD_SA"` to `gcloud builds submit` and confirm the caller
has `iam.serviceAccounts.actAs` on it. The `roles/secretmanager.viewer` grant
lets the deploy reference secret names without reading their values. The
runtime service account, not the CI service account, reads the secret values.
If Cloud Run rejects the deploy with a Secret Manager permission error, grant
the CI identity `roles/secretmanager.secretAccessor` on the four staging
secrets only. Do not widen this to the project.

### 6.4 Create the Turso staging database

```bash
turso group create --location aws-ap-southeast-1 "$TURSO_GROUP"
turso db create "$TURSO_DB" --group "$TURSO_GROUP" --size-limit 1gb --wait
turso db show "$TURSO_DB" --url
turso db tokens create "$TURSO_DB" --expiration 30d
```

`db tokens create` prints the token. Redirect it directly to a protected file
or pipe it directly into Secret Manager. Do not paste it into chat, a shell
argument, CI logs, or this repository. Record the database URL and token
expiry in the deployment record, not the token value.

### 6.5 Load Secret Manager versions

Use a protected file or stdin. Never use `--data-file` with a repository
`.env` path and never put a value in the command line.

```bash
# Example for a random session secret, generated locally.
openssl rand -base64 48 | \
  gcloud secrets create staging-session-secret \
    --data-file=- \
    --replication-policy=automatic \
    --project "$STAGING_PROJECT"

# Example for values already captured in protected files.
gcloud secrets create staging-turso-url \
  --data-file=/protected/staging/turso-url \
  --replication-policy=automatic \
  --project "$STAGING_PROJECT"

gcloud secrets create staging-turso-auth-token \
  --data-file=/protected/staging/turso-token \
  --replication-policy=automatic \
  --project "$STAGING_PROJECT"

gcloud secrets create staging-exit-pin \
  --data-file=/protected/staging/exit-pin \
  --replication-policy=automatic \
  --project "$STAGING_PROJECT"
```

### 6.6 Apply migrations and bootstrap exactly one superadmin

These commands run from the same commit as the image. They read database
credentials from the process environment, never from command-line arguments.
`migrate` and `bootstrap` are not in the runtime image today.

```bash
export TURSO_DATABASE_URL="$(
  gcloud secrets versions access latest \
    --secret=staging-turso-url \
    --project "$STAGING_PROJECT"
)"
export TURSO_AUTH_TOKEN="$(
  gcloud secrets versions access latest \
    --secret=staging-turso-auth-token \
    --project "$STAGING_PROJECT"
)"

cargo run --locked --manifest-path backend/Cargo.toml --bin migrate

export BOOTSTRAP_SUPERADMIN_USERNAME="<staging-superadmin-username>"
export BOOTSTRAP_SUPERADMIN_PASSWORD_FILE="/run/secrets/staging-bootstrap-password"
cargo run --locked --manifest-path backend/Cargo.toml --bin bootstrap

unset TURSO_DATABASE_URL TURSO_AUTH_TOKEN
unset BOOTSTRAP_SUPERADMIN_USERNAME BOOTSTRAP_SUPERADMIN_PASSWORD_FILE
```

Bootstrap requirements from `backend/src/bootstrap.rs` and
`backend/src/auth/password.rs`: username 3 to 32 bytes, password 8 to 200
bytes, no default credentials, no sample exams. The password must come from a
protected file, not an inline command-line value, and must be a fresh staging
credential. The command is idempotent and creates only one active superadmin.

### 6.7 Build the static SPA

Run in a clean environment with no production secrets exported. Do not commit
or deploy a `.env` file.

```bash
bun install --frozen-lockfile
bun run build
node check-static-build.js build
```

The build must contain `build/index.html`, `build/_app/immutable/`, no
adapter-node `server/` directory, no server-only module markers, and no live
secret sentinel values.

### 6.8 Deploy Cloud Run

Approval gate: confirm the project, region, service name, secret names, Turso
database, and budget. Then:

```bash
gcloud builds submit \
  --config=cloudbuild.staging.yaml \
  --project "$STAGING_PROJECT" \
  --substitutions=_STAGING_ORIGIN="$STAGING_ORIGIN"
```

The guard step refuses to run in `examshield-cbt-2026`, refuses a service name
other than `examshield-staging`, refuses a region other than
`asia-southeast1`, refuses a production secret prefix, and refuses a missing
or non-HTTPS staging origin.

### 6.9 Verify Cloud Run directly

Cloud Run is intentionally reachable at its `*.run.app` URL because Hosting
rewrites require it. Do not advertise that URL to students.

```bash
SERVICE_URL="$(
  gcloud run services describe "$STAGING_SERVICE" \
    --project "$STAGING_PROJECT" \
    --region "$STAGING_REGION" \
    --format='value(status.url)'
)"

curl -fsS "$SERVICE_URL/health/live"
curl -fsS "$SERVICE_URL/health/ready"
curl -sS -o /dev/null -w '%{http_code} %{content_type}\n' "$SERVICE_URL/api/unknown"
curl -fsS "$SERVICE_URL/teacher/login" | grep -q _app/immutable
```

Expected: liveness 200, readiness 200 only after schema verification, unknown
API path JSON 404, and `/teacher/login` returns the SPA shell. A readiness
failure usually means missing or wrong Turso configuration, schema mismatch,
or an unreachable database.

### 6.10 Deploy Hosting

Approval gate: Cloud Run verification above passed, and the static build is
from the same commit as the image. Then:

```bash
firebase deploy \
  --only hosting \
  --config firebase.staging.json \
  --project "$STAGING_PROJECT" \
  --non-interactive
```

Do not omit `--config`, `--project`, or `--only hosting`. Do not use
`--only firestore:rules,hosting`. The staging config has no Firestore block.

### 6.11 Verify the same-origin path

```bash
curl -fsS "$STAGING_ORIGIN/health/live"
curl -fsS "$STAGING_ORIGIN/health/ready"
curl -sS -o /dev/null -w '%{http_code} %{content_type}\n' "$STAGING_ORIGIN/api/unknown"
curl -fsS "$STAGING_ORIGIN/teacher/monitoring" | grep -q _app/immutable
curl -sS -o /dev/null -w '%{http_code}\n' "$STAGING_ORIGIN/_app/immutable/missing.js"
curl -sSI "$STAGING_ORIGIN/teacher/login" | grep -i '^content-security-policy:'
```

Expected: HTML routes return the SPA shell, `/api/unknown` returns JSON 404,
missing hashed assets return 404, and CSP is present. Then perform a manual
browser smoke test with the staging superadmin: login, create a synthetic
exam, open the student flow, heartbeat, finish, teacher monitoring, admin
settings, and logout. Do not use real student data.

### 6.12 Record the release pair

Record in the deployment log:

- staging project ID and Hosting site ID
- Cloud Run service, region, revision name, image digest, and build ID
- Firebase Hosting release/version identifier and release time
- git commit SHA
- Turso database name, group, region, schema version, token expiry
- budget name and alert thresholds
- operator and approval reference

Never record secret values or Turso tokens.

## 7. Secret handling

Rules:

1. Secret values exist only in Secret Manager and process memory. They are
   never written to git, `.env` committed to the repo, build arguments, image
   layers, Firebase config, shell history, CI logs, or chat.
2. Cloud Run reads secrets through `--set-secrets`. The Cloud Build template
   uses `--set-secrets` for `TURSO_DATABASE_URL`, `TURSO_AUTH_TOKEN`,
   `SESSION_SECRET`, and `EXIT_PIN`.
3. The runtime identity has `secretmanager.secretAccessor` on those four
   secret resources only. It has no project-wide Secret Manager role.
4. Bootstrap password uses `BOOTSTRAP_SUPERADMIN_PASSWORD_FILE`. Inline
   `BOOTSTRAP_SUPERADMIN_PASSWORD` is supported by the binary but is not
   recommended for staging deployment because it is easier to leak into
   process listings or logs.
5. Do not print `gcloud secrets versions access` output. Redirect it into the
   process environment or a protected file only.
6. Do not enable shell tracing while database credentials are exported.
7. Rotate the Turso token and session secret if either may have been exposed.
   Revoke the old Turso token before deleting it. Rotating `SESSION_SECRET`
   invalidates all staging sessions.
8. Build scans:
   - `node check-static-build.js build` scans built assets for sentinel
     environment values and server-only markers.
   - `scripts/check-client-secrets.mjs` from Phase G1/F2 is a separate gate
     when it exists.
   - The coarse image scan in `docs/deploy/staging-container.md` is not a
     substitute for the asset scan.
9. Never put a Turso token, session secret, password, cookie, PIN, or form URL
   in a log. The backend's `SecretString` and sanitized error paths are the
   intended mechanism; do not add debug printing around them.

## 8. Cost guardrails

Staging is capped, synthetic, and disposable. These guardrails are part of the
approval gate.

| Resource | Guardrail |
|---|---|
| Cloud Run | `--min-instances=0`, `--max-instances=3`, `--cpu=1`, `--memory=512Mi`, `--concurrency=80`, `--timeout=60`, request-based billing via `--cpu-throttling` |
| Cloud Run billing | No always-on instances, no minimum warm capacity, no healthcheck probe that requires instance-based billing |
| Cloud Build | One-off manual builds, `E2_HIGHCPU_8`, 1-hour timeout; no push-triggered staging rebuild loop |
| Artifact Registry | Keep the last 5 images and delete untagged images after 14 days; verify the policy after the first push |
| Cloud Logging | 7-day retention for staging where policy allows; exclude health probe spam if it is noisy, without excluding auth or error logs |
| Turso | Dedicated group and database, `--size-limit`, no replicas, 30-day token expiry, synthetic data only, delete after the test window |
| Firebase Hosting | Staging site is not advertised, no custom domain, no bulk traffic; keep release history bounded |
| Load tests | Only against the staging origin, only with synthetic accounts, only while the budget is visible; never production |

Create a budget before the first deploy. Example, using the staging billing
account and a small cap chosen by the owner:

```bash
gcloud billing budgets create \
  --billing-account="<billing-account-id>" \
  --display-name="examshield-staging" \
  --budget-amount=25USD \
  --filter-projects="projects/$STAGING_PROJECT" \
  --threshold-rule=percent=0.50 \
  --threshold-rule=percent=0.80 \
  --threshold-rule=percent=1.00
```

Cloud Billing budget **spend caps** can pause Cloud Run workloads in the
project when the cap is reached. That is acceptable for staging and should be
tested before a load test. It is not a production strategy.

Kill switch, staging only, after approval:

- Stop new Hosting traffic by rolling back or removing the staging release.
- Stop Cloud Run cost by deleting the staging service, or by keeping max
  instances at 3 and not sending traffic. A budget spend cap is the backstop.
- Delete only resources named in the staging deployment record. Never delete
  by broad label or by project-wide wildcard.

## 9. Rollback

Separate static Hosting and separate Cloud Run mean there are two rollback
surfaces. Roll back both when the static shell and API contract changed
together.

### 9.1 Before any new writes

This is the easy case. Staging has synthetic data only.

1. Record current Cloud Run revision and traffic:
   ```bash
   gcloud run services describe "$STAGING_SERVICE" \
     --project "$STAGING_PROJECT" \
     --region "$STAGING_REGION" \
     --format='yaml(status.latestReadyRevisionName,status.traffic)'
   ```
2. Shift all Cloud Run traffic to the previous known-good revision:
   ```bash
   gcloud run services update-traffic "$STAGING_SERVICE" \
     --project "$STAGING_PROJECT" \
     --region "$STAGING_REGION" \
     --to-revisions="<previous-revision>=100"
   ```
3. Roll back Hosting to the previous release using the Firebase console
   Release history table, or redeploy the previous recorded commit with
   `firebase.staging.json`. Do not rely on an undocumented CLI rollback.
4. Re-run the same-origin health, API 404, SPA fallback, and missing-asset
   checks.
5. Verify login and one synthetic exam flow.

### 9.2 After new writes

Migrations are forward-only. There is no automatic down migration. Do not
point the rolled-back API at a database with an incompatible newer schema.

- If the new deployment did not write, recreate or restore the empty staging
  database and rerun migrations and bootstrap.
- If the new deployment wrote synthetic data, preserve the database for
  inspection. A rollback is a data reconciliation decision, not just a
  traffic switch.
- Never switch staging to the production Turso database or production
  Firestore to "recover" staging.
- Never delete the old staging database, image, revision, or Hosting release
  until the owner approves cleanup.

### 9.3 Rollback stop conditions

Stop and escalate if any of these occur:

- A command targets `examshield-cbt-2026` or the production Cloud Run service.
- The Turso URL or token does not belong to the staging database.
- Readiness fails after a rollback.
- Login, CSRF, or session behavior is broken.
- CSP blocks the SPA, Font Awesome, or the Google Forms iframe.
- Hosting serves `index.html` for missing hashed assets.
- Unexpected 5xx, unauthorized mutations, or lost/duplicated attempt state.
- Spend approaches the budget threshold or instance count stays above 0 when
  idle.
- Any secret value appears in output, logs, an image layer, or a build.

## 10. Deployment approval gates

| Gate | Owner approval required | Evidence |
|---|---|---|
| G0 | Staging project, billing budget, and spend cap | Project ID is not production; budget exists |
| G1 | Turso group, database, token, and Secret Manager versions | Resource names and expiry recorded; no values in logs |
| G2 | Migration and bootstrap | Schema version recorded; one superadmin; no sample data |
| G3 | Cloud Run deploy | Guard output, image digest, revision, health checks |
| G4 | Hosting deploy | Static build check, Cloud Run health, release ID |
| G5 | Browser and load testing | Synthetic-only accounts, same-origin checks, cost within budget |
| G6 | Cleanup | Explicit resource names; staging only |

Production cutover is **not** a gate in this runbook. It requires the separate
cutover and rollback runbooks from Phase H and explicit written approval after
the measured performance and cost report.

## 11. Cleanup

Only after approval, and only by explicit staging resource name:

```bash
# Examples. Do not run without checking each name against the deployment record.
firebase hosting:channel:list --project "$STAGING_PROJECT"
gcloud run services delete examshield-staging \
  --project "$STAGING_PROJECT" \
  --region "$STAGING_REGION"
gcloud artifacts repositories delete examshield-staging \
  --project "$STAGING_PROJECT" \
  --location "$STAGING_REGION"
gcloud secrets delete staging-turso-url --project "$STAGING_PROJECT"
gcloud secrets delete staging-turso-auth-token --project "$STAGING_PROJECT"
gcloud secrets delete staging-session-secret --project "$STAGING_PROJECT"
gcloud secrets delete staging-exit-pin --project "$STAGING_PROJECT"
turso db destroy examshield-staging
turso group destroy examshield-staging
```

`turso db destroy` and `turso group destroy` are destructive. Confirm the
organization, group, and database names first. Never delete production
resources by label, wildcard, or shared prefix.

## 12. References

- Firebase Hosting configuration, rewrite and header priority:
  https://firebase.google.com/docs/hosting/full-config
- Firebase Hosting to Cloud Run, including the unauthenticated invocation
  requirement and supported regions (`asia-southeast1` is supported):
  https://firebase.google.com/docs/hosting/cloud-run
- Firebase Hosting cache and `__session` cookie behavior:
  https://firebase.google.com/docs/hosting/manage-cache
- Cloud Run request-based billing:
  https://cloud.google.com/run/docs/configuring/billing-settings
- Turso Singapore region and group location `aws-ap-southeast-1`:
  https://turso.tech/blog/turso-cloud-now-runs-in-singapore-and-frankfurt
- Turso scoped tokens:
  https://docs.turso.tech/sdk/authorization
- Approved architecture:
  `docs/superpowers/specs/2026-11-15-rust-turso-csr-design.md`
- Migration plan:
  `docs/superpowers/plans/2026-11-15-rust-turso-csr-migration.md`
- Existing image packaging notes:
  `docs/deploy/staging-container.md`
