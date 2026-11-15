# ExamShield SQL schema

Task B3 schema portion only. This directory currently contains:

- `0001_initial.sql` - initial SQLite/libSQL-compatible schema for the empty Turso database.
- `0002_rate_limits.sql` - shared rate-limit buckets.
- `0003_monitoring_revision.sql` - monotonic attempt revision for the monitoring feed.
- `0004_nullable_legacy_logs.sql` - nullable `logs.attempt_id` / `logs.kind` for legacy audit rows.
- `tests/schema_test.sh` - standalone local validation using the `sqlite3` CLI.

The migration runner (`backend/src/storage/migrate.rs`), startup schema check, and the
idempotent Argon2id admin bootstrap command are separate work. This schema deliberately contains
no `INSERT` statements, sample exam, sample users, or default credentials.

## Running the validation

```sh
bash backend/migrations/tests/schema_test.sh
```

Requires only `sqlite3`. The test creates a temporary database, applies the migration, and removes
the database on exit. It does not read `.env`, use Turso, or touch any deployed service.

Latest local result (SQLite 3.53.4): `96 passed, 0 failed`.

## Tables

| Table | Purpose | Key columns |
| --- | --- | --- |
| `schema_migrations` | Applied migration ledger | `version` PK, `checksum`, `applied_at` |
| `accounts` | Teacher and superadmin identities | normalized unique `username`, `password_hash`, `role`, `active`, `session_version`, timestamps |
| `exams` | Exam schedules and form URL policy | `subject`, `date`, `start_time`, `end_time`, `duration`, `pin`, `url`, `uses_global_url`, timestamps |
| `attempts` | Student exam sessions | `exam_id`, snapshot `subject`, `student_name`, `nisn`, `client_id`, `status`, `deadline`, counters, unlock fields, timestamps |
| `logs` | Append-only audit trail | nullable `attempt_id` / `kind` (legacy rows predate them), `reason`, snapshot student/exam fields, legacy display `timestamp`, `created_at` |
| `settings` | Singleton portal settings | `id = 'portal'`, `google_form_url`, `webhook_url`, `initialized`, timestamps |

Column mapping follows `docs/contracts/api-inventory.md` and the current `src/lib/server/**`
store. JSON camelCase names are mapped by the future Rust repository; for example
`studentName` -> `student_name`, `usesGlobalUrl` -> `uses_global_url`, and log `violationType` ->
`reason`.

## Conventions and constraints

- Persisted created/updated/ended timestamps are UTC ISO-8601 strings with milliseconds
  (`2026-11-15T13:50:00.000Z`). SQLite defaults use
  `strftime('%Y-%m-%dT%H:%M:%fZ', 'now')`, so lexicographic ordering matches time ordering.
- `attempts.deadline` is integer Unix milliseconds.
- Exam `date` and `start_time`/`end_time` reproduce the captured legacy regex validation only:
  `YYYY-MM-DD` and `HH:MM`. Semantic range checks such as rejecting `25:99` remain application
  validation, because the contract explicitly accepts that value.
- Exam PINs are stored as text with 4-6 digits so leading zeros survive.
- `exams` enforces the captured URL policy: empty `url` requires `uses_global_url = 1`, and a
  non-empty `url` requires `uses_global_url = 0`.
- Attempt counters are non-negative; `status` is `active|finished|expired`; an `active` attempt
  cannot have `ended_at`. Finished/expired rows may transition in one write, and the legacy
  expiration path is not over-constrained.
- `logs` rejects updates and deletes through triggers, preserving append-only audit evidence. The
  stored reason allows up to 512 characters because extension audit text prefixes the 200-character
  supplied reason. `attempt_id` and `kind` are nullable so pre-2026 audit documents that recorded
  neither field survive migration without a fabricated identifier or kind. When present, both keep
  their non-empty check and `kind` keeps the reviewed kind set. Migration `0004` rebuilds the table
  to change the constraints, copies every value, recreates the indexes, and recreates both
  append-only triggers.
- `settings` permits at most one row, identified by `id = 'portal'`. The row is not seeded; the
  repository should fall back to empty URLs until the runner/bootstrap or first update creates it.
  A created row defaults to `initialized = 1`, matching the legacy store's post-initialization
  shape.

## Indexes

| Index | Query served |
| --- | --- |
| `ux_accounts_username` (unique) | normalized username lookup and duplicate rejection |
| `idx_accounts_role_active` | active-superadmin counts and role administration |
| `idx_exams_date_start_time` | today's exams and dashboard schedule grouping |
| `idx_exams_created_at_id` | stable insertion-order exam listing |
| `idx_attempts_nisn_status` | a student's current/unfinished attempt lookup |
| `idx_attempts_status_deadline` | active/open monitoring and expiration scans |
| `idx_attempts_updated_at_id` | keyset delta pagination on `(updated_at, id)` |
| `idx_attempts_created_at_id` | stable full-list and today's-attempt scans |
| `idx_attempts_exam_id` | exam progress and per-exam attempt lookup |
| `idx_logs_created_at_id` | stable newest-first audit pagination |
| `idx_logs_kind_created_at` | dashboard "violations today" counts |
| `idx_logs_attempt_id_created_at` | per-attempt audit history |

## Deliberate omissions

- **No unique live-attempt constraint.** The legacy lifecycle supports expired-attempt replacement
  and extension/resume transitions. A partial unique index on `(nisn)` for unfinished rows would
  reject documented transitions. The at-most-one-live-attempt invariant must be enforced
  atomically in Task D2; the schema test proves two active rows can be inserted so that a later
  migration does not silently rely on an incompatible uniqueness rule.
- **No foreign keys from `attempts`/`logs` to `exams`.** `DELETE /api/exams/:id` must retain
  attempts and audit context. Cascades would erase history; `RESTRICT` would break the documented
  delete behavior. Snapshot columns carry the subject.
- **No seed data.** Accounts, exams, settings, and credentials are provisioned by explicit
  operations only.
- **No raw re-application guard.** `CREATE TABLE` without `IF NOT EXISTS` intentionally fails if
  the file is replayed. The migration runner must lock, check `schema_migrations` and checksums,
  and run each version exactly once.

## Validation coverage

`tests/schema_test.sh` covers:

1. clean application to an empty database and rejection of raw replay;
2. absence of `INSERT` statements and seed rows in every table;
3. table, trigger, column, and explicit index inventory, including `(updated_at,id)` and
   `(created_at,id)` key order;
4. absence of unique/partial indexes on `attempts` and absence of cascading foreign keys;
5. account normalization, unique username, role/active/session-version checks and ISO timestamps;
6. exam field-shape, PIN, duration, subject, date/time, and URL/global-URL checks, including the
   contract-compatible `25:99` acceptance;
7. attempt status, device length, counters, deadline, unlock code, and transition checks; two
   active rows for one NISN to guard against incompatible live-attempt uniqueness;
8. log kind, length, counter, snapshot, append-only update/delete rejection, and timestamp checks;
9. settings singleton shape, empty defaults, and initialized flag checks;
10. `schema_migrations` version, checksum, duplicate, and timestamp checks.

## Follow-ups outside this ownership

- Implement the serialized migration runner and startup schema/checksum verification.
- Implement the idempotent first-superadmin bootstrap with Argon2id and Secret Manager input.
- Prove live-attempt exclusivity under concurrent writers in Task D2 instead of using a schema
  uniqueness rule.
- Add remote Turso verification once the opt-in test environment is authorized.
