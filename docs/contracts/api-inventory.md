# Legacy API and page-load contract inventory

Date: 2026-11-15
Status: captured from the current SvelteKit + file-store backend before the Rust/Turso port.
Scope: Task A1 of `docs/superpowers/plans/2026-11-15-rust-turso-csr-migration.md`.

This inventory is the reference behavior for the Rust service. It is derived from the actual
route handlers and from an isolated copy of the legacy backend. It is not a design proposal for
new behavior. Intentional divergences are listed separately in the compatibility decisions.

## 1. How the reference harness works

`tests/contracts/reference.test.js` starts the built legacy service (`node build`) once per fixture
file with:

- a fresh temporary `DATA_DIR`
- `DATA_DRIVER=file`
- a synthetic `SESSION_SECRET`, `EXIT_PIN`, exam PIN and Google Form URL
- synthetic teacher and superadmin accounts
- no inherited Firebase, Turso or production environment variables
- `COOKIE_SECURE=false` so HTTP cookies can be exercised locally

The harness sends each fixture case, compares status, selected headers and a normalized body
shape, and captures fixture variables such as generated exam and attempt IDs. Volatile IDs,
timestamps and generated codes are matched by type or pattern, not snapshotted.

Commands:

```sh
npm run build
node --test tests/contracts/reference.test.js
```

Set `CONTRACT_BUILD=1` to force a fresh build. The harness only ever writes under an OS temporary
directory and deletes it afterwards. It does not read `.env`, does not use Firestore, and does not
target production.

Fixtures live in `tests/contracts/fixtures/` and record, per case, the request method, path, body,
role, expected status, expected response shape and expected headers.

## 2. Shared conventions

- API payloads are JSON. Error payloads are `{message}` with an optional `code`.
- All authenticated API responses send `cache-control: no-store`.
- Security headers on every response: `x-content-type-options: nosniff`,
  `referrer-policy: strict-origin-when-cross-origin`, `permissions-policy`,
  `x-frame-options: DENY`. Production also sends HSTS and CSP.
- Request body limit is the adapter-node default `BODY_SIZE_LIMIT=512K` (512 KiB). No route
  overrides it.
- Persisted ISO timestamps are UTC strings. Attempt deadlines are Unix milliseconds.
- School-day logic uses `Asia/Jakarta` with a fixed UTC+7 offset, independent of host timezone.
- The only auth cookie is `__session`: `Path=/`, `HttpOnly`, `SameSite=Lax`, `Max-Age=43200`
  (12 hours), and `Secure` when `NODE_ENV=production` unless `COOKIE_SECURE=false`.
- A legacy `examshield_session` cookie is deleted when seen.
- Login and PIN checks use timing-safe comparison and Argon2id password hashes.
- The frontend guard is not authorization. Every API route checks its own role.

## 3. Route inventory

| Methods | Path | Access | Success | Main failure statuses |
|---|---|---|---|---|
| POST | `/api/login` | public | 200 `{ok,user}` and `__session` | 400, 401, 429 |
| POST | `/api/logout` | public | 200 `{ok:true}` and cookie deletion | none |
| GET | `/api/bootstrap` | public | 200 `{exams,policy}` | none |
| GET | `/api/exams` | public or teacher | 200 `{exams}` | none |
| POST | `/api/exams` | teacher | 201 teacher exam | 400, 401 |
| DELETE | `/api/exams/:id` | teacher | 200 `{ok:true}` | 401, 404 |
| POST | `/api/exams/:id/shuffle-pin` | teacher | 200 `{exam}` | 401, 404 |
| POST | `/api/exams/:id/unlock` | public/student | 200 unlock payload | 400, 403, 404, 409, 429, 500 |
| GET | `/api/attempts` | teacher | 200 monitoring payload | 401 |
| POST | `/api/attempts/:id/heartbeat` | device-bound student | 200 `{ok,attempt,serverNow}` or 204 empty | 400, 403, 404, 429 |
| POST | `/api/attempts/:id/resume` | device-bound student | 200 resume payload | 400, 403, 404, 409, 429 |
| POST | `/api/attempts/:id/exit` | device-bound student + supervisor PIN | 200 `{ok:true}` | 400, 401, 404, 429 |
| POST | `/api/attempts/:id/violations` | device-bound student | 200 counters | 400, 403, 404, 409, 429 |
| POST | `/api/attempts/:id/unlock` | device-bound student + unlock code | 200 `{ok,attempt}` | 400, 401, 403, 404, 409, 429 |
| POST | `/api/attempts/:id/extend` | teacher | 200 `{ok,attempt}` | 400, 401, 404, 409 |
| POST | `/api/attempts/:id/force-end` | teacher | 200 `{ok,attempt}` | 401, 404 |
| POST | `/api/attempts/:id/teacher-unlock` | teacher | 200 `{ok,attempt}` | 401, 404, 409 |
| POST | `/api/attempts/:id/unlock-code` | teacher | 200 `{ok,attempt}` | 401, 404, 409 |
| GET | `/api/logs` | teacher | 200 `{logs,limit}` | 401 |
| GET | `/api/settings` | teacher | 200 `{settings}` | 401 |
| POST | `/api/settings` | teacher | 200 `{settings}` | 400, 401 |
| GET | `/api/admin/settings` | superadmin | 200 `{settings}` | 401, 403 |
| POST | `/api/admin/settings` | superadmin | 200 `{settings}` | 400, 401, 403 |
| GET | `/api/policy` | public | 200 `{policy}` | none |
| GET | `/api/admin/policy` | superadmin | 200 `{policy}` | 401, 403 |
| POST | `/api/admin/policy` | superadmin | 200 `{policy}` | 400, 401, 403 |
| GET | `/api/admin/accounts` | superadmin | 200 `{accounts}` | 401, 403 |
| POST | `/api/admin/accounts` | superadmin | 201 `{account}` | 400, 401, 403, 409 |
| PATCH | `/api/admin/accounts/:id` | superadmin | 200 `{account}` | 400, 401, 403, 404, 409 |
| DELETE | `/api/admin/accounts/:id` | superadmin | 200 `{ok:true}` | 401, 403, 404, 409 |

There is no legacy `GET /api/exams/:id`, no `GET /api/session`, and no legacy teacher read APIs.
Those are new CSR endpoints in spec section 4 and must be derived from the page-load shapes below.

## 4. Auth routes

### POST `/api/login`

Request `{username, password}`. Username is trimmed and normalized to lowercase for lookup.
Password is treated as a string.

- IP bucket: 20 attempts per 10 minutes.
- Per-username bucket: 5 attempts per 10 minutes.
- A blocked bucket returns 429 with `Retry-After` seconds and
  `{message:"Terlalu banyak percobaan. Coba lagi dalam N detik."}`.
- Malformed JSON returns 400 `{message:"Format permintaan tidak valid."}`.
- Unknown, inactive or wrong-password accounts all return the same 401
  `{message:"Username atau Password Guru Salah!"}`. Unknown and inactive accounts still run a
  dummy Argon2id verification.
- Success resets both buckets, sets `__session`, and returns
  `{ok:true,user:{id,username,role}}`.
- Rate limits are per instance. This is a documented production gate, not a property to preserve.

### POST `/api/logout`

Always returns `{ok:true}` and deletes `__session` and the legacy cookie. No CSRF token or body is
required by the handler. Same-origin protection must be added in Rust.

## 5. Exam routes

### GET `/api/exams`

- Public callers receive `{exams:[publicExam]}`.
- A caller with a valid teacher or superadmin session receives `{exams:[teacherExam]}`.
- Public exam: `{id,subject,date,startTime,endTime,duration,hasForm}`.
- Teacher exam: public fields plus `{pin,url,usesGlobalUrl}`.
- Public projections never include `pin`, `url` or `usesGlobalUrl`.
- `hasForm` is true when the exam has a URL, or when it has no URL and global URL use is enabled
  and a global form URL is configured.
- The list is in stored insertion order. There is no pagination and no explicit sort.

### POST `/api/exams`

Teacher only. Validation order and messages:

1. `subject` non-empty and at most 120 characters:
   `"Mata pelajaran wajib diisi (maksimal 120 karakter)."`
2. `date` exactly `YYYY-MM-DD`: `"Tanggal tidak valid."`
3. `startTime` and `endTime` exactly `HH:MM`: `"Jam mulai dan jam selesai tidak valid."`
4. `duration` integer 1 to 600: `"Durasi harus antara 1 dan 600 menit."`
5. `pin` exactly 4 to 6 digits: `"PIN ujian harus 4-6 digit angka."`
6. Optional `url` parseable with protocol `http:` or `https:`:
   `"Link Google Form tidak valid."`

The created ID is `exam_<uuid>`. An empty URL stores `url:""` and `usesGlobalUrl:true`. A non-empty
URL stores that value and `usesGlobalUrl:false`. Success is 201 with a teacher exam.

Times are not semantically validated beyond the regex. `25:99` passes validation.

### DELETE `/api/exams/:id`

Teacher only. Deletes the stored exam and returns `{ok:true}`. Missing exam returns 404
`{message:"Jadwal ujian tidak ditemukan."}`. Existing attempts and logs keep their snapshot fields.

### POST `/api/exams/:id/shuffle-pin`

Teacher only. Generates a random numeric PIN. Length is preserved when the current PIN is 4 to 6
digits, otherwise length 4. Returns 200 `{exam}` with teacher fields. Missing exam returns 404.

### POST `/api/exams/:id/unlock`

Public student start or resume. Rate limit is 8 requests per 5 minutes per address and exam ID,
with `Retry-After` on 429.

Request `{pin, studentName, nisn, clientId}`.

- `pin` is trimmed. `studentName` is trimmed and truncated to 120 characters. `nisn` is trimmed
  and truncated to 40 characters. `clientId` is trimmed and truncated to 80 characters.
- Missing exam: 404 `"Jadwal ujian tidak ditemukan."`
- Empty `studentName` or `nisn`: 400 `"Nama dan NISN wajib diisi."`
- `clientId` shorter than 8 characters: 400 `"Identitas perangkat tidak valid."`
- Wrong PIN: 403 `"PIN ujian salah! Silakan tanyakan kepada pengawas/guru."`
- A successful PIN check resets the rate bucket.
- A student with an existing unexpired attempt for another exam receives 409 `code:"other-exam"`.
- An expired previous attempt is marked expired and audited. Re-unlocking the same exam receives
  409 `code:"expired"`.
- A same-exam attempt on another device increments violations and strikes, writes an audit log, and
  returns 409 `code:"other-device"`.
- A same-device attempt resumes instead of creating a new attempt.
- No configured form URL returns 500 with a message to set the global URL.

Success payload:

```json
{
  "ok": true,
  "resumed": false,
  "url": "https://...",
  "exam": {"id": "...", "subject": "...", "date": "YYYY-MM-DD", "startTime": "HH:MM",
           "endTime": "HH:MM", "duration": 90, "hasForm": true},
  "attempt": {
    "id": "...", "examId": "...", "subject": "...", "studentName": "...", "nisn": "...",
    "status": "active", "deadline": 1760000000000, "remainingSeconds": 5400,
    "violations": 0, "strikes": 0, "unlockCount": 0, "extensionCount": 0,
    "endedAt": null, "exitReason": null
  },
  "serverNow": 1760000000000
}
```

The attempt ID is the bearer identifier for student routes. It is not an auth cookie.

## 6. Attempt routes

### GET `/api/attempts`

Teacher only. Query parameters:

- `status`: optional exact filter. Special value `open` means active attempts plus expired attempts
  ended in the last 12 hours.
- `limit`: default 200, truncated to an integer and clamped to 1 through 500.
- `since`: ISO timestamp. If parseable, greater than 0 and not in the future, the route returns a
  delta of attempts whose `updatedAt` is greater than `since`.
- A non-`open` `status` filter is applied after the full or delta query, so it can return fewer
  rows than the limit.

Response:

```json
{"attempts": [...], "serverNow": 1760000000000, "mode": "full|delta",
 "nextSince": "2024-01-01T00:00:00.000Z"}
```

`Server-Timing: attempts;dur=<decimal>` is always sent. Teacher attempt fields are the student
fields plus:

```json
{"startedAt": "...", "createdAt": "...", "updatedAt": "...", "endedAt": null,
 "exitReason": null, "resumeCount": 0, "extensionCount": 0, "extendedMs": 0,
 "lastExtendedAt": null, "lastExtensionReason": null, "locked": false,
 "unlockCode": "123456", "lastViolationAt": null, "lastViolationReason": null}
```

Ordering: full teacher list is by ascending `createdAt` because the file store sorts that way.
`open` is sorted by ascending deadline. Delta is ascending `updatedAt`.

`nextSince` is currently `startedAt - 2000 ms`, not the query completion time or a stable upper
watermark. This is a known correctness weakness. The Rust service must use keyset pagination on
`(updated_at,id)` with a captured upper watermark instead of copying this behavior.

### POST `/api/attempts/:id/heartbeat`

Device-bound student. Rate limit 120 per minute per address and attempt ID.

- `clientId` shorter than 8: 400 `"Identitas perangkat tidak valid."`
- Missing attempt: 404 `code:"not-found"`.
- Wrong device: 403 `code:"wrong-device"`.
- If `now >= deadline` and status is active, the attempt becomes expired, `endedAt` is set,
  `exitReason` is `"Waktu ujian habis"`, and an expired audit entry is written.
- Response `{ok:true,attempt:clientStatus,serverNow}` whenever something the client renders changed.
- `Server-Timing: heartbeat;dur=<decimal>` is sent with the 200 response.
- The request may echo the fields the page already renders: `status`, `violations`, `unlockCount`,
  `extensionCount`, `locked`, `remainingSeconds`. When all six match the stored status (counters
  compare `>=` so a client ahead of the cache still counts as current, remaining time within 2 s),
  the response is `204 No Content` with no body and no `Server-Timing`. The client keeps its local
  deadline and counters. Any missing field, status change, new violation, unlock, extension,
  lockdown or timer drift beyond 2 s returns the full 200 body.
- Clients should force a periodic full resync (the SPA sends only `clientId` on every tenth beat)
  so counters and the deadline are re-anchored even if an echoed state ever matched by mistake.
- Client status fields: `id,status,deadline,remainingSeconds,violations,strikes,unlockCount,
  extensionCount,endedAt,exitReason`.
- Heartbeats on finished attempts return 200 with `status:"finished"`.
- An unchanged heartbeat performs no write and answers 204. The attempt snapshot is served from an
  in-process cache after the first read, so `Server-Timing` stays in the sub-millisecond range for
  the handler. Every 10 seconds a background task reloads all attempts this instance served in the
  last two minutes with a few batched `id IN (...)` reads (`src/features/attempts/snapshot.rs`),
  so steady-state heartbeats cost one large query per 500 students instead of one query each.
  Same-instance writes invalidate the entry immediately; a write served by another instance
  becomes visible at the next refresh (at most 10 s), or after the 15 s TTL if the refresher is
  not running.

### POST `/api/attempts/:id/resume`

Device-bound student. Rate limit 60 per minute per address and attempt ID.

- Missing attempt: 404. Wrong device: 403 `code:"wrong-device"`. Finished: 409
  `code:"finished"`. Expired: 409 `code:"expired"` after marking expired.
- A resume more than 1500 ms after the last resume or start, and not immediately after an
  extension, increments violations and strikes and writes a `reload` audit entry.
- Success `{ok:true,resumed:true,attempt,exam,url,serverNow}`. `exam` is the public projection.

### POST `/api/attempts/:id/exit`

Device-bound student plus supervisor PIN. Rate limit 6 per 5 minutes per address and attempt ID.

- `clientId` shorter than 8: 400.
- Wrong exit PIN: 401 `"PIN Guru Salah! Konfirmasi dengan pengawas Anda."`
- Missing attempt: 404. Wrong device: 403.
- Ends the attempt with the supplied reason or `"Ujian diakhiri dengan PIN guru"`.
- Already finished attempts return success without another audit entry.
- Success `{ok:true}`.

### POST `/api/attempts/:id/violations`

Device-bound student. Rate limit 60 per minute per address and attempt ID.

- Body `{clientId,reason}`. Missing client ID or reason: 400
  `"Data pelanggaran tidak lengkap."`
- Missing attempt: 404. Wrong device: 403. Expired attempt: 409 `code:"expired"`, with
  `expired:true` added by the route.
- Same reason within 3000 ms is deduplicated. It returns the existing counters and does not write a
  second audit entry.
- A new violation increments violations and strikes and returns
  `{ok:true,violations,strikes,shouldLock}`. `shouldLock` is true at 3 strikes.
- Reasons are trimmed and truncated to 200 characters.

### POST `/api/attempts/:id/unlock`

Device-bound student with the current unlock code. Rate limit 6 per 5 minutes per address and
attempt ID.

- Wrong device: 403. Missing attempt: 404. Non-active or expired: 409 `code:"expired"`.
- Missing code: 409 `code:"code-missing"`.
- Wrong code: 401 `code:"wrong-code"`. Non-digits are stripped, so a code with no digits fails.
- Success resets strikes to 0, increments `unlockCount`, rotates `unlockCode`, records an unlock
  audit entry, and returns `{ok:true,attempt:clientAttempt}`.
- The code is re-checked inside the mutation so two concurrent requests cannot spend the same code.

### POST `/api/attempts/:id/extend`

Teacher only.

- Missing attempt: 404. Finished: 409 `code:"finished"`.
- `minutes` must be an integer 1 to 120: 400 `code:"invalid-minutes"`.
- `reason` trimmed must be at least 5 characters and is truncated to 200:
  400 `code:"reason-required"`.
- Deadline base is `max(now,current deadline)`, so extending an expired attempt revives it.
- Expired attempts become active and get `resumeAfterExtension:true`.
- Increments `extensionCount`, adds `extendedMs`, records `lastExtendedAt`,
  `lastExtensionReason`, and writes an extend audit entry.
- Success `{ok:true,attempt:teacherAttempt}`.

### POST `/api/attempts/:id/force-end`

Teacher only. Ends any attempt with reason `"Diakhiri oleh guru melalui panel"`. Missing attempt is
404. Writes an exit audit entry. Success `{ok:true,attempt:teacherAttempt}`.

### POST `/api/attempts/:id/teacher-unlock`

Teacher only. Active attempts only. Resets strikes, increments `unlockCount`, rotates the unlock
code, and writes an unlock audit entry. Missing attempt 404, non-active 409 `code:"expired"`.
Success `{ok:true,attempt:teacherAttempt}`.

### POST `/api/attempts/:id/unlock-code`

Teacher only. Active attempts only. Rotates the code without clearing strikes and writes an
`unlock-code` audit entry. Missing attempt 404, non-active 409 `code:"expired"`.
Success `{ok:true,attempt:teacherAttempt}`.

## 7. Logs, settings and admin routes

### GET `/api/logs`

Teacher only. `limit` defaults to 200 and is truncated and clamped to 1 through 1000. Returns
`{logs,limit}` newest first. A log contains `id, createdAt, timestamp, studentName, nisn, subject,
violationType, totalViolations, kind, attemptId`. `timestamp` is a legacy locale string produced by
`toLocaleString('id-ID')`; `createdAt` is the machine-readable UTC ISO timestamp.

### GET and POST `/api/settings`

Teacher only. GET returns the full stored settings object:
`{googleFormUrl,webhookUrl,initialized,updatedAt}`. This leaks the global form URL to teachers, not
only to superadmins.

POST accepts `{webhookUrl}` only. Empty string clears it. A non-empty value must be HTTPS,
hostname `script.google.com`, no port, and path starting with `/macros/`. Invalid values return
400 `"URL webhook harus berupa https://script.google.com/macros/... dari Apps Script."`
The response is the full stored settings object.

### GET and POST `/api/admin/settings`

Superadmin only. GET returns `{settings:{googleFormUrl,webhookUrl}}`. POST accepts
`{googleFormUrl}` only, allows empty string, and otherwise requires a parseable `http:` or `https:`
URL. Invalid value returns 400 `"URL Google Form tidak valid."` The response contains only
`{settings:{googleFormUrl}}`.

### GET `/api/policy`

Public. Returns the editable supervision policy stored in the singleton `settings` row:
`{policy:{strikesBeforeLockdown,awayIgnoreMs,awayLockMs,maxViolationReasonLength,attemptResumeGraceMs,violationDedupeMs}}`.
The student proctoring client reads this endpoint and falls back to compiled defaults when the
request fails. Values are cached in-process for 15 seconds, so a save converges across instances
within that window.

### GET and POST `/api/admin/policy`

Superadmin only. GET returns the same `{policy}` projection. POST accepts `{policy:{...}}` with all
six numeric fields and returns the stored policy. Bounds: strikes 1 through 10; `awayIgnoreMs` 0
through 60000; `awayLockMs` 0 through 300000 and greater than `awayIgnoreMs`;
`maxViolationReasonLength` 50 through 200; `attemptResumeGraceMs` 0 through 10000;
`violationDedupeMs` 0 through 60000. Invalid values return 400
`"Kebijakan pengawasan tidak valid."` A successful save updates the serving instance's cache
immediately.

### GET and POST `/api/admin/accounts`

Superadmin only. GET returns `{accounts}` with public account fields
`{id,username,role,active,createdAt,updatedAt}`. Password hash and session version are never
returned.

POST accepts `{username,password,role?}`. Role defaults to `teacher`; only `teacher` and
`superadmin` are accepted. Username rules: trimmed and lowercased, then
`^[a-z0-9][a-z0-9._-]{2,31}$`. Password is 8 to 200 characters. Duplicate usernames return 409
`code:"username-taken"`. Validation errors return 400 `code:"account-invalid"` with the Indonesian
message. Success is 201 `{account}`.

### PATCH and DELETE `/api/admin/accounts/:id`

Superadmin only.

- PATCH accepts username, password, role and active. Password changes bump `sessionVersion`, which
  invalidates existing sessions. Active must be a boolean. Empty password is ignored by the route.
- A superadmin cannot demote or disable their own account: 403 `code:"self-protected"`.
- Removing the final active superadmin returns 409 `code:"last-superadmin"`.
- DELETE cannot delete the current account: 403 `code:"self-protected"`.
- Missing account returns 404 `code:"account-not-found"`.
- Session revocation is resolved by reading the account and comparing the session version on every
  request.

## 8. Page-load shapes

These are the shapes produced by the legacy server loads. The `__data.json` payloads are devalue
encoded; the shapes below are after decoding. They define the new `GET /api/teacher/*`,
`GET /api/session` and `GET /api/admin/bootstrap` responses.

### Root `/` and `GET /api/exams`

`{exams:[publicExam]}` with no PIN, URL or `usesGlobalUrl`.

### Teacher layout

```json
{"user":{"id":"...","username":"...","role":"teacher"},"loginScreen":false,
 "pathname":"/teacher/monitoring"}
```

Anonymous access to `/teacher/**` redirects 303 to
`/teacher/login?next=<urlencoded current path and search>`. A teacher visiting `/teacher/login` is
redirected 303 to `/teacher`. The login page accepts `next` only when it starts with `/teacher`,
otherwise it returns `/teacher`.

### `/teacher` dashboard

```json
{"dashboard":{
  "stats":{"activeCount":0,"finishedToday":0,"expiredCount":0,"violationsToday":0,
           "completionRate":0},
  "attentionAttempts":[],
  "activeAttempts":[],
  "examProgress":[],
  "todayExams":[],
  "recentLogs":[],
  "today":"YYYY-MM-DD",
  "serverNow":1760000000000},
 "serverNow":1760000000000,
 "today":"YYYY-MM-DD"}
```

Dashboard rules from `teacher-dashboard.js`:

- Active attempts are ordered by shortest remaining time, capped at 8.
- Attention attempts require at least 2 strikes, at least 3 violations, or at most 300 seconds
  remaining. They are ordered by strikes desc, violations desc, remaining asc, capped at 8.
- Expired attempts are counted when ended in the last 12 hours.
- Completion rate is finished attempts created today divided by attempts created today, rounded.
- `violationsToday` counts only log kind `violation` created today.
- Exam progress groups by exam id, uses a subject fallback when the exam is missing, and includes
  today's exams with zero attempts. Ordering puts today first, then start time, then subject.
- `todayExams` includes today's exams ordered by start time with
  `state` of `upcoming|running|finished`.
- `recentLogs` is newest first, capped at 10, with
  `{id,kind,studentName,nisn,subject,violationType,timestamp,createdAt}`.

### `/teacher/monitoring`

`{active:[teacherAttempt],serverNow}`. `active` uses the `status=open` semantics: active plus
expired in the last 12 hours, sorted by ascending deadline, capped at 500.

### `/teacher/exams`

`{exams:[teacherExam],today:"YYYY-MM-DD"}`.

### `/teacher/settings`

`{settings:{webhookUrl},policy:{strikesBeforeLockdown:3,awayIgnoreMs:1200,awayLockMs:6000,
maxViolationReasonLength:200,attemptResumeGraceMs:1500,violationDedupeMs:3000}}`.

### `/teacher/violations`

`{logs:[log],logLimit:500,truncated:boolean}`. `truncated` is true when the log count equals 500.

### `/admin`

For a non-superadmin teacher:
`{user:{id,username,role},accounts:[],settings:null,database:null}`.

For a superadmin:

```json
{"user":{"id":"...","username":"...","role":"superadmin"},
 "accounts":[publicAccount],
 "settings":{"googleFormUrl":"...","webhookUrl":"..."},
 "database":{"driver":"file|firestore","dataDir":"...|undefined","driverOverride":"file|firestore|null",
             "firebaseConfigured":false}}
```

The public account list excludes password hash and session version.

## 9. Rate limits

Rate limiting is intentionally not enforced by the application. The former in-memory and
Turso-backed fixed-window limiters were removed because they added database round trips and
global lock contention to every hot path. Deployments that need abuse protection must provide it
at the edge, proxy, or platform layer. The historical `rate_limit_buckets` migration remains so
existing databases keep a valid migration ledger.

## 10. Compatibility decisions and known gaps

These are reviewed differences between the legacy backend and the Rust target. They are not
accidental behavior changes.

1. Unknown `/api/*` paths currently return an HTML 404 page from SvelteKit. The Rust service must
   return a JSON 404 for `/api/*`, as required by the design.
2. Legacy endpoints `GET /api/session`, `GET /api/teacher/dashboard`,
   `GET /api/teacher/monitoring`, `GET /api/teacher/exams`, `GET /api/teacher/violations`,
   `GET /api/teacher/settings` and `GET /api/admin/bootstrap` do not exist. Their required shapes
   are defined by the page loads above.
3. The legacy delta watermark `startedAt - 2000 ms` can miss writes during a truncated query. The
   Rust service must use keyset pagination on `(updated_at,id)` with an upper watermark. Do not
   copy the legacy watermark contract.
4. `GET /api/settings` exposes the global form URL to teachers. The new read endpoint should
   preserve the current fields unless a separately approved privacy change is made.
5. Application-level rate limits were removed. Abuse protection is delegated to the edge,
   proxy, or platform layer.
6. JSON mutation endpoints do not carry an explicit CSRF token. SvelteKit rejects form-content
   cross-site POSTs, but JSON endpoints rely mostly on `SameSite=Lax`. Rust must enforce an
   explicit origin/CSRF policy for cookie-authenticated state changes.
7. The legacy `BODY_SIZE_LIMIT` default is 512 KiB. The Rust service must set an explicit bounded
   body limit and return a JSON error rather than an HTML adapter page.
8. The isolated harness cannot inject a fixed clock. Deadline expiry is tested by patching the
   isolated JSON store and restarting the service. Rust tests must use an injected clock.
9. Webhook delivery is not exercised end to end because it requires an external Apps Script host.
   Only URL allowlist validation and best-effort call semantics were inspected. Persist the audit
   record before delivery; do not claim guaranteed delivery.
10. Session version revocation and last-superadmin protection are implemented but not exhaustively
    exercised by the HTTP fixtures. Unit and race coverage belongs to Tasks C1 and C2.
11. The legacy store has no transaction isolation. Race outcomes observed on the file store are
    not correctness evidence for Turso. Task B2 and Task D2 must prove transaction semantics.
12. No real student data, NISN, password, PIN, token or form URL is present in fixtures. All values
    are synthetic.

## 11. Fixture coverage

| Fixture file | Coverage |
|---|---|
| `api-auth.json` | public and teacher exam projections, root page load, anonymous redirect, safe login `next`, malformed JSON, wrong password, cookie attributes, disabled account, role denial, logout, unknown API, login 429 with `Retry-After` |
| `api-exams.json` | exam create validation, public projection without PIN or URL, teacher projection with PIN and URL, PIN shuffle, delete, explicit URL, teacher and admin settings, webhook validation, account create/update/delete, duplicate and invalid input |
| `api-attempts.json` | wrong PIN, short device ID, start, same-device resume, other-device 409, heartbeat before and at deadline, wrong device, malformed JSON, resume, violation dedupe and third strike, teacher unlock, monitoring full and delta with `Server-Timing`, wrong unlock code, code rotation, extension, force-end, finished immutability, exit PIN, 404s, unlock 429 with `Retry-After` |
| `api-teacher.json` | teacher exams, settings and violations page loads, dashboard shape and ordering fields, monitoring page load, logs limits, restricted and superadmin admin page loads, anonymous monitoring redirect |

Assertions intentionally check stable shape and status, not generated IDs, timestamps, PINs or
unlock codes. The harness normalizes those with typed placeholders and captured variables.

## 12. Evidence from the legacy run

The reference harness passed against the isolated legacy service:

```text
4 fixtures, 4 passed, 0 failed
```

The existing repository checks also passed:

```text
npm test: 67 passed, 0 failed
npm run check: 0 errors, 0 warnings
```
