# Moving the Rust candidate to Singapore

Status: planned, not executed. Nothing in this document has been applied to the
live project. The current production service stays in `asia-southeast2` until
the cutover below is run deliberately.

## Decision on 2026-12-09: do not move now

The numbers below were written before the heartbeat snapshot cache and the
empty 204 response existed. Those changes remove the database round trip from
the dominant request, so the reason to move has mostly disappeared while the
client-facing hop remains:

| Change | Effect on the move |
|---|---|
| Heartbeats now serve from the process snapshot cache | The highest-volume endpoint makes no Turso call in steady state, so co-location saves it nothing and the extra edge-to-origin hop makes it slower |
| One batched refresh per 10 s | Cross-region latency lands on a background task, not on a request |
| Remaining Turso calls are low frequency | Unlock, resume, violations, page bootstrap, teacher polling. Saving 15-20 ms on those is invisible next to the 15-20 ms added to every heartbeat |
| Tier correction | `asia-southeast1` is a Cloud Run Tier 1 region and `asia-southeast2` is Tier 2, so Singapore is 29 percent cheaper per vCPU-second, not cost-neutral as stated below. At the measured $0.10 per exam hour that is 3 cents |

Measured on 7-9 December in Jakarta: CPU p95 4.8 percent, 57 ms of instance time
per request, 45,968 requests in the peak hour. That 57 ms was the reason this
document existed. Re-measure it after the cache is deployed before revisiting.

Move only if the post-deploy measurement still shows a hot endpoint blocked on
Turso, for example a heartbeat p95 above 20 ms caused by database waits, or if
teacher polling grows to the point where every teacher generates a read every
few seconds. Otherwise, keep the service in Jakarta and leave the database in
Singapore.

## Why

| Fact | Value |
|---|---|
| Turso database region | `aws-ap-southeast-1` (Singapore) |
| Cloud Run region today | `asia-southeast2` (Jakarta) |
| Staging Cloud Run region | `asia-southeast1` (Singapore) |
| Typical Jakarta to Singapore RTT | ~15-20 ms |

Every libsql call pays that cross-region round trip. The unlock path now needs
one statement, the dashboard issues several, and authenticated requests re-read
the account row. Moving the stateless service next to the database removes the
hop from every one of those calls.

The trade is client to server distance. Firebase Hosting serves the SPA from its
CDN, so only `/api/**` and `/health/**` move. A Jakarta student gains roughly
10-15 ms on the request leg and saves 15-20 ms per database round trip, so a
single-query endpoint is roughly a wash and anything with two or more queries is
a clear win. Writes benefit most because Turso serializes them globally.

## Cost

Correction: Singapore (`asia-southeast1`) is a Cloud Run Tier 1 region at
$0.000024 per vCPU-second, while Jakarta (`asia-southeast2`) is Tier 2 at
$0.0000336, so the move would cut compute cost by about 29 percent. At the
measured $0.10 per exam hour that is 3 cents, which does not pay for the
operational risk. The original claim that the move was cost-neutral was wrong.
The intended saving was shorter request duration, fewer retries after a timeout,
and fewer 504/500 responses during an exam-start burst, because a retry re-runs
the whole request and its database work. The snapshot cache now addresses that
without a region change.

Two small new costs: a second Artifact Registry repository (storage is billed
per GiB-month) and possible cold-start image pull if the image is not in the
same region as the service. Build the image in Singapore to avoid the cross
region pull.

Not included here: raising `--min-instances` from 0 to 1 removes cold starts
during an exam burst. At 1 vCPU and 1 GiB that is roughly 13 USD/month of idle
instance time. Decide separately.

## Current service shape

Captured from `examshield-rust-candidate` in `asia-southeast2` on 2026-12-09.

| Setting | Value |
|---|---|
| Image | `asia-southeast2-docker.pkg.dev/examshield-cbt-2026/examshield/rust-candidate:050e957` |
| Service account | `examshield-rust-run@examshield-cbt-2026.iam.gserviceaccount.com` |
| CPU / memory | 1 vCPU / 1 GiB |
| Concurrency | 40 |
| Min / max instances | 0 / 3 |
| Timeout | 60 s |
| CPU throttling | on |
| Startup CPU boost | on |
| Port | 8080 |
| Env | `APP_ENV=production`, `COOKIE_SECURE=true`, `ALLOWED_ORIGIN=https://examshield-cbt-2026.web.app,https://examshield-cbt-2026.firebaseapp.com` |
| Secrets | `examshield-rust-turso-url`, `examshield-rust-turso-token`, `examshield-rust-session-secret`, `exit-pin`, `google-form-url` |

## Cutover

Run from the repository root. Set the variables once.

```bash
PROJECT=examshield-cbt-2026
OLD_REGION=asia-southeast2
NEW_REGION=asia-southeast1
SERVICE=examshield-rust-candidate
RUNTIME_SA=examshield-rust-run@$PROJECT.iam.gserviceaccount.com
AR_REPO=examshield
TAG=$(git rev-parse --short HEAD)
SG_IMAGE=$NEW_REGION-docker.pkg.dev/$PROJECT/$AR_REPO/rust-candidate:$TAG
```

### 1. Create the Singapore Artifact Registry repository

```bash
gcloud artifacts repositories create "$AR_REPO" \
  --project="$PROJECT" \
  --location="$NEW_REGION" \
  --repository-format=docker \
  --description="ExamShield Rust images"

gcloud auth configure-docker "$NEW_REGION-docker.pkg.dev"
```

Skip the create command if the repository already exists.

### 2. Build and push the image in Singapore

```bash
gcloud builds submit \
  --project="$PROJECT" \
  --tag="$SG_IMAGE" \
  .
```

The root `Dockerfile` builds the static frontend and the Rust binary with the
pinned toolchain digests. Keep the image in the new region so cold starts do not
pull it across regions.

### 3. Deploy the new service without touching hosting

Cloud Run names are regional, so the same service name can exist in both
regions. The old service keeps serving traffic.

```bash
gcloud run deploy "$SERVICE" \
  --project="$PROJECT" \
  --region="$NEW_REGION" \
  --image="$SG_IMAGE" \
  --platform=managed \
  --allow-unauthenticated \
  --service-account="$RUNTIME_SA" \
  --port=8080 \
  --memory=1Gi \
  --cpu=1 \
  --concurrency=40 \
  --min-instances=0 \
  --max-instances=3 \
  --timeout=60 \
  --cpu-throttling \
  --startup-cpu-boost \
  --set-env-vars="APP_ENV=production,COOKIE_SECURE=true,ALLOWED_ORIGIN=https://examshield-cbt-2026.web.app,https://examshield-cbt-2026.firebaseapp.com" \
  --set-secrets="TURSO_DATABASE_URL=examshield-rust-turso-url:latest,TURSO_AUTH_TOKEN=examshield-rust-turso-token:latest,SESSION_SECRET=examshield-rust-session-secret:latest,EXIT_PIN=exit-pin:latest,GOOGLE_FORM_URL=google-form-url:latest" \
  --quiet
```

### 4. Smoke test the new service directly

```bash
URL=$(gcloud run services describe "$SERVICE" \
  --project="$PROJECT" --region="$NEW_REGION" \
  --format='value(status.url)')

curl -fsS "$URL/health"
```

Check `gcloud run services logs read "$SERVICE" --project="$PROJECT" --region="$NEW_REGION" --limit=50`
for startup or Turso connection errors before flipping traffic.

### 5. Flip Firebase Hosting to the new region

Edit only these files:

- `firebase.production-live-rust.json`: both `rewrites[].run.region` values.
- `firebase.production-rust.json`: both `rewrites[].run.region` values.

Both go from `asia-southeast2` to `asia-southeast1`. The `serviceId` stays
`examshield-rust-candidate` because the service name did not change.

```bash
npx --yes firebase-tools@latest deploy \
  --only hosting \
  --config firebase.production-live-rust.json \
  --project "$PROJECT" \
  --non-interactive
```

Do this only after step 4 passes. Deploying hosting before the Singapore
service exists makes `/api/**` and `/health/**` fail.

### 6. Verify the public site

```bash
curl -fsS https://examshield-cbt-2026.web.app/health
```

Then exercise one login, one exam list, one unlock, one heartbeat, and one
teacher dashboard against the public site. Confirm the new revision in
`gcloud run services describe "$SERVICE" --region="$NEW_REGION"` receives
traffic and that Cloud Logging shows no 5xx increase.

### 7. Remove the Jakarta service after a soak

Keep the old service for at least one full exam day so rollback is instant.
Then:

```bash
gcloud run services delete "$SERVICE" \
  --project="$PROJECT" --region="$OLD_REGION" --quiet
```

Optionally delete the old image tags from the Jakarta repository. Do not delete
the `examshield` repository if the legacy Bun service still uses it.

## Rollback

Revert the two region values in `firebase.production-live-rust.json` and
`firebase.production-rust.json` to `asia-southeast2`, then redeploy hosting with
the same command as step 5. The Jakarta service is untouched until step 7, so
rollback is a hosting-only change and takes seconds.

## Things that do not change

- Turso database, URL, and auth token. Secrets are global.
- `ALLOWED_ORIGIN`, cookies, CSRF, and the service account.
- The legacy Bun service in `firebase.json` and `cloudbuild.yaml`.
- `firebase.staging.json` and the staging service, already in Singapore.
