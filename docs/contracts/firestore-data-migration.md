# Firestore data migration contract (offline tooling)

Date: 2026-11-16
Status: offline transformation, validation, and a read-only REST exporter are implemented; production export execution, authorization, and cutover are **not** approved.

This contract describes `scripts/migrate-firestore/**` and
`tests/migrate-firestore/**`. It supersedes the earlier empty-database-only
assumption for planning purposes. It does **not** authorize access to
production or staging Firestore, `.env`, real credentials, or a deployment.

## 1. Scope and safety boundary

The tool:

- reads an operator-supplied **local JSON snapshot**;
- validates and transforms it into target Turso/SQLite rows;
- emits a deterministic data-only SQL bundle and a redacted report;
- can rehearse an apply into a **brand-new local SQLite file** using the reviewed
  `backend/migrations/*.sql` schema.

The tool does not:

- connect to Firestore, Firebase, Turso, Cloud Run, or Secret Manager;
- read `.env`, service-account files, tokens, or credentials;
- invoke `firebase-admin`, `fetch`, HTTP clients, or any deployment command;
- modify an existing database or file;
- perform a remote apply;
- handle live writes during export.

The default mode is a dry run. It writes no database. The only write modes are:

1. `--sql-out <new-directory>` writes reviewed files with `0600` permissions.
2. `--apply --target <new-local-file> --confirm APPLY_OFFLINE_REHEARSAL` creates a
   new local SQLite rehearsal database.

Remote apply remains a separate, explicitly authorized cutover operation that
must use the generated bundle and report after review. Never split student
traffic between old and new revisions.

## 2. Required input

A JSON snapshot is required. Native `gcloud firestore export` LevelDB output is
not parsed. Produce JSON with a read-only exporter during an authorized export
window, for example a separate operator-run script that calls
`db.collection(name).get()` and writes each document as `{id, data}` with
`createTime`/`updateTime` where available. That exporter is deliberately not part
of this repository change because it needs production credentials.

Accepted shapes:

```json
{
  "formatVersion": 1,
  "exportedAt": "2026-11-16T00:00:00.000Z",
  "projectId": "synthetic-examshield",
  "collections": {
    "accounts": [{ "id": "acc_1", "username": "guru", "...": "..." }],
    "exams": [],
    "attempts": [],
    "logs": []
  },
  "settings": {
    "id": "portal",
    "googleFormUrl": "https://docs.google.com/forms/...",
    "webhookUrl": "https://script.google.com/macros/...",
    "initialized": true,
    "updatedAt": "2026-11-12T10:00:00.000Z"
  }
}
```

Also accepted:

- flat top-level `accounts`/`exams`/`attempts`/`logs` arrays;
- `{ "documents": [...] }` wrappers;
- document arrays where each item has `_collection` or `collection`;
- a directory of `accounts.json`, `exams.json`, `attempts.json`, `logs.json`,
  `settings.json`, `metadata.json` (or the same files under `collections/`);
- `.jsonl` variants;
- wrapper documents `{id, data}`, `{documentId, data}`, `{id, ...fields}`, and
  Firestore REST `{name, fields}` typed values;
- Firestore `Timestamp` objects (`{_seconds,_nanoseconds}`), ISO strings with a
  timezone, and Unix milliseconds.

Document `createTime`/`updateTime` metadata is used only when an application
timestamp is absent, and that fallback is reported as a warning.

## 3. Collection and field mapping

Timestamps are canonicalized to UTC ISO-8601 with millisecond precision
(`YYYY-MM-DDTHH:MM:SS.mmmZ`). Attempt deadlines remain integer Unix
milliseconds. Naked local timestamps are rejected; the tool never guesses a
timezone.

### accounts -> accounts

| Firestore | Target | Transformation |
|---|---|---|
| document id | `id` | preserved; inline id must match or the plan blocks |
| `username` | `username` | trim + lowercase; validation `^[a-z0-9][a-z0-9._-]{2,31}$` |
| `passwordHash` | `password_hash` | preserved byte-for-byte; must be the reviewed Argon2id PHC shape |
| `role` | `role` | `teacher` or `superadmin` |
| `active` | `active` | boolean -> 1/0; missing defaults to 1 with a warning |
| `sessionVersion` | `session_version` | non-negative integer; missing defaults to 0 |
| `createdAt` | `created_at` | required timestamp |
| `updatedAt` | `updated_at` | required timestamp |

Duplicate ids and usernames that collide after normalization block the plan.

### exams -> exams

| Firestore | Target | Transformation |
|---|---|---|
| document id | `id` | preserved |
| `subject` | `subject` | 1-120 characters |
| `date` | `date` | `YYYY-MM-DD` |
| `startTime`, `endTime` | `start_time`, `end_time` | `HH:MM`; legacy out-of-range values are preserved with a warning |
| `duration` | `duration` | integer 1-600 |
| `pin` | `pin` | 4-6 digits |
| `url` | `url` | preserved; empty or non-empty |
| `usesGlobalUrl` / legacy `usesEnvUrl` | `uses_global_url` | boolean; legacy fallback `usesEnvUrl ?? !url` |
| `createdAt`, `updatedAt` | `created_at`, `updated_at` | required; document metadata may supply them |

Target CHECK constraints require `url = '' AND uses_global_url = 1` or
`url <> '' AND uses_global_url = 0`. A conflicting source document blocks the
plan instead of being rewritten.

### attempts -> attempts

| Firestore | Target | Transformation |
|---|---|---|
| document id | `id` | preserved |
| `examId` | `exam_id` | preserved; a missing exam is a warning because deleted exams must retain attempt history |
| `subject`, `studentName`, `nisn`, `clientId` | snake_case columns | length validated |
| `status` | `status` | `active`, `finished`, or `expired` |
| `startedAt`, `createdAt`, `updatedAt` | snake_case columns | required timestamps |
| `deadline` | `deadline` | positive integer Unix milliseconds |
| counters | snake_case columns | non-negative integers; missing defaults to 0 with a warning |
| `unlockCode` | `unlock_code` | null or exactly six digits |
| optional event timestamps/reasons | snake_case columns | canonical timestamps; reasons <= 200 characters |
| `resumeAfterExtension` | `resume_after_extension` | boolean -> 1/0 |
| `lastResumeAt` | `last_resume_at` | if absent, deterministically falls back to `startedAt` with a warning |

An `active` attempt with `endedAt` is impossible in the target schema and blocks
the plan. Missing `lastResumeAt` is the only attempt timestamp defaulted; every
other required attempt timestamp blocks when absent.

### logs -> logs

Firestore audit documents created by `recordAttemptLog` contain
`violationType`, not `reason`.

| Firestore | Target | Transformation |
|---|---|---|
| document id | `id` | preserved |
| `attemptId` | `attempt_id` | optional; missing/null is preserved as SQL `NULL` and is never inferred |
| `kind` | `kind` | optional; when present, one of `violation`, `unlock`, `unlock-code`, `exit`, `reload`, `expired`, `extend`; missing/null stays `NULL` and is never inferred |
| `violationType` (fallback `reason`) | `reason` | 1-512 characters; `violationType` wins |
| `totalViolations` | `total_violations` | non-negative integer |
| `studentName`, `nisn`, `subject` | snake_case snapshot columns | length validated |
| `timestamp` | `timestamp` | legacy id-ID display string preserved |
| `createdAt` | `created_at` | required canonical timestamp |
| legacy `detail` | none | blocks by default; explicit `--allow-dropped-fields` downgrades to warning |

Logs remain append-only in the target schema. Production rehearsal found 27
older audit documents with the exact shape
`createdAt,id,nisn,studentName,subject,timestamp,totalViolations,violationType`;
they carry neither `attemptId` nor `kind`. Nine newer documents carry both. The
transform therefore emits `NULL` for an absent identifier or kind. It does not
copy the document id into `attempt_id`, derive `kind` from `violationType`, or
drop the row. Migration `0004_nullable_legacy_logs.sql` makes both columns
nullable and rebuilds `logs` without changing any stored value.

Orphan attempt references are kept with a warning because discarding audit
history would be silent data loss. A log whose `attemptId` was absent is not an
orphan: relationship checks apply only when the value is present.
`--strict-relationships` turns a present-but-missing attempt reference into a
blocking error.

### settings/portal -> settings

| Firestore | Target | Transformation |
|---|---|---|
| document id `portal` | `id = 'portal'` | any other id blocks |
| `googleFormUrl` | `google_form_url` | default `''`; preserved without URL rewriting |
| `webhookUrl` | `webhook_url` | default `''`; preserved without URL rewriting |
| `initialized` | `initialized` | boolean -> 1/0; default 1 |
| `updatedAt` | `updated_at` | required timestamp |
| none | `created_at` | set to `updatedAt` with a warning because Firestore has no createdAt |

A missing settings document produces no row and only a warning. The target
repository serves its defaults until a row is created. Multiple settings
documents block the plan.

## 4. Metadata and unknown data

- Recognized top-level metadata: `formatVersion`, `exportedAt`, `projectId`,
  `metadata`/`_metadata`, `collections`, `settings`, and the four collections.
- Document metadata `createTime`/`updateTime` is used only as a timestamp
  fallback and is reported.
- Unknown top-level keys, unknown collections, documents without ids, and
  unrecognised input files **block by default**.
- Unknown fields inside a known document **block by default**.
- `--allow-dropped-fields` downgrades those data-loss findings to explicit
  warnings. It never silently ignores them.
- Credential-like keys (`private_key`, `client_email`, `service_account`,
  `auth_token`, plaintext `password`, etc.) and credential-like values always
  block.

## 5. Password hash compatibility

Legacy Node/Bun `hashPassword` uses Argon2id with `m=19456,t=2,p=1`, producing a
PHC string. The Rust auth module uses the same algorithm and parameters and
verifies standard PHC strings. The migration therefore preserves
`passwordHash` unchanged when it matches:

```
$argon2id$v=19$m=19456,t=2,p=1$<salt>$<hash>
```

Non-Argon2id hashes, nonstandard Argon2 parameters, bcrypt/plaintext values, and
malformed PHC strings are **blocking errors**. Rewriting or rehashing passwords
requires a plaintext password or a verified external rehash path and is an
**external auth issue**, not a data-migration decision. No auth files are
modified by this change. The redacted report lists incompatible paths but never
prints hashes.

## 6. Collisions and fail-closed rules

| Condition | Result |
|---|---|
| Duplicate document id within a collection | blocking error |
| Inline document `id` differs from wrapper/document id | blocking error |
| Username collision after trim/lowercase | blocking error |
| Unknown field/collection/top-level key/input file | blocking by default |
| Credential-like field or value | blocking error |
| Missing required timestamp | blocking unless document metadata exists or `--fill-missing-timestamps` is supplied |
| Invalid/ambiguous timestamp | blocking error |
| Active attempt with `endedAt` | blocking error |
| Invalid role/status/kind/unlock code/PIN/counter | blocking error |
| Exam URL/global-URL policy conflict | blocking error |
| Duplicate settings document or non-portal id | blocking error |
| Attempt references absent exam | warning; attempt retained |
| Log has no `attemptId`/`kind` | accepted; both target columns are `NULL` |
| Log references an absent attempt | warning by default; blocking with `--strict-relationships` |
| Log snapshot differs from current attempt | warning; log snapshot preserved |
| Missing settings document | warning; no fabricated row |
| Missing attempt counters | explicit default-to-0 warning |
| Missing `lastResumeAt` | explicit fallback-to-`startedAt` warning |

No plan with any error can generate SQL or apply.

## 7. CLI

```sh
# Dry run, redacted summary.
node scripts/migrate-firestore/migrate.mjs --input ./snapshot.json

# Emit a reviewed SQL bundle and report into a new directory.
node scripts/migrate-firestore/migrate.mjs \
  --input ./snapshot.json \
  --sql-out ./migration-review

# Explicitly accept unused/dropped legacy fields and fill absent timestamps.
node scripts/migrate-firestore/migrate.mjs \
  --input ./snapshot.json \
  --allow-dropped-fields \
  --fill-missing-timestamps 2026-11-16T00:00:00.000Z

# Guarded local rehearsal; creates only a new SQLite file.
node scripts/migrate-firestore/migrate.mjs \
  --input ./snapshot.json \
  --apply \
  --target ./rehearsal.db \
  --confirm APPLY_OFFLINE_REHEARSAL
```

Exit codes: `0` valid dry run or successful local rehearsal, `1` validation
blockers, `2` usage error, `3` guard or unexpected failure.

Generated files:

- `data.sql` - data-only `INSERT` statements after the reviewed schema
  migrations; contains password hashes, mode `0600`, never commit;
- `manifest.json` - counts, table order, data SHA-256, source SHA-256;
- `report.json` - redacted counts, issues, password-compatibility counts, apply
  result.

## 8. Apply architecture and guards

Local rehearsal:

1. Refuses a plan with any error.
2. Refuses URLs (`turso://`, `libsql://`, `http(s)://`), existing files,
   symlinks, `.env` paths, and missing parent directories.
3. Requires the exact confirmation phrase.
4. Applies the reviewed migrations and data bundle in one `BEGIN IMMEDIATE`
   transaction to a new file.
5. Verifies `PRAGMA integrity_check` and every table count.
6. On failure, rolls back and removes the file this run created.

Remote Turso apply is deliberately absent. An authorized operator must:

1. review `report.json` and `data.sql`;
2. verify the target is the intended empty database and that writes are frozen;
3. take a snapshot/backup and record schema version;
4. apply the reviewed backend migrations through the normal migration runner;
5. apply `data.sql` in a transaction using an approved path;
6. verify row counts, checksums, login, exam, attempt, log, and settings reads;
7. retain the pre-apply snapshot and old Firestore data until explicitly
   authorized to delete anything.

## 9. Verification

Run the offline suite:

```sh
node --test tests/migrate-firestore/
```

The suite covers timestamp parsing, snapshot shapes, REST values, redaction,
unknown data, collisions, relationship handling, password-hash blockers, SQL
determinism/escaping, report determinism, guard refusals, rollback cleanup, and
CLI exit behavior. It uses synthetic fixtures only.

## 10. Open blockers and follow-ups

1. **Production export must be authorized and executed separately.** Use
   `scripts/migrate-firestore/export.mjs` during an approved write-freeze
   window; see `docs/contracts/firestore-export.md`. The exporter is read-only
   but has not been run against production or staging.
2. **Remote apply is not implemented.** Only a local SQLite rehearsal exists.
   Remote execution, authorization, and reconciliation need separate approval.
3. **Non-standard password hashes are blocked.** Rehash/recovery is an external
   auth decision; no auth files are changed here.
4. **Static snapshot only.** Writes after export are not captured. Freeze writes
   or use a consistent export before the final rehearsal and apply.
5. **Unknown collections/fields require an operator decision.** They block by
   default; `--allow-dropped-fields` must be a reviewed, explicit choice.
6. **Orphan log policy.** Default retention preserves audit history. Use
   `--strict-relationships` if the operator decides an orphan is unacceptable.
7. **Firestore `createTime`/`updateTime` availability.** If the exporter omits
   them and application timestamps are absent, the operator must supply
   `--fill-missing-timestamps`.
8. **Sessions do not migrate.** Old Firestore `__session` cookies are not valid
   after cutover; users must log in again. Account rows and password hashes are
   preserved.
9. **Revision, legacy logs, and append-only triggers.** Target migrations
   `0002`/`0003` add rate-limit and monitoring-revision objects, and `0004`
   makes `logs.attempt_id` and `logs.kind` nullable for legacy audit rows. The
   rehearsal applies `0001`, `0002`, `0003`, and `0004`; attempt revisions are
   assigned by the target triggers, and log rows remain update/delete
   protected. The remote import worker verifies this exact schema, including
   the rebuilt `logs` table and the four ledger versions.
