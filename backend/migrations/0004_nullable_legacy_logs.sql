-- ExamShield legacy audit rows with absent identifier and kind fields.
--
-- Target: SQLite/libSQL-compatible Turso database after 0001_initial.sql,
-- 0002_rate_limits.sql, and 0003_monitoring_revision.sql.
--
-- Production rehearsal found 27 older Firestore audit documents that predate
-- both `attemptId` and `kind`. Their exact field shape is:
--
--   createdAt, id, nisn, studentName, subject, timestamp,
--   totalViolations, violationType
--
-- Nine newer documents carry `attemptId` and `kind`. The pre-0004 target
-- schema required both columns, so preserving the older rows without inventing
-- an attempt id or audit kind requires nullable columns.
--
-- SQLite cannot drop a NOT NULL constraint with ALTER TABLE, so this migration
-- rebuilds `logs` and copies every value exactly. No column is added, removed,
-- defaulted, or rewritten. The copy is ordered by the original rowid so the
-- legacy newest-first tie-break (`created_at DESC, rowid DESC`) keeps the same
-- relative order for rows that share a millisecond.
--
-- Null semantics:
--   * `attempt_id IS NULL` means the legacy document did not record an attempt.
--     It is not replaced with a generated or inferred identifier.
--   * `kind IS NULL` means the legacy document did not record an audit kind.
--     It is not inferred from `violationType` or any other field.
--   * When either value is present it keeps the original non-empty check and,
--     for `kind`, the exact accepted kind set.
--
-- Append-only integrity survives the rebuild: the update/delete rejection
-- triggers are recreated after the table rename, and the three log indexes are
-- recreated with their reviewed names and key order.

CREATE TABLE logs_0004_nullable (
    id                TEXT PRIMARY KEY NOT NULL CHECK (length(trim(id)) > 0),
    -- Nullable only for legacy audit rows that never recorded an attempt.
    attempt_id        TEXT CHECK (
                          attempt_id IS NULL
                          OR length(trim(attempt_id)) > 0
                      ),
    -- Nullable only for legacy audit rows that never recorded a kind.
    kind              TEXT CHECK (
                          kind IS NULL
                          OR kind IN ('violation', 'unlock', 'unlock-code', 'exit', 'reload', 'expired', 'extend')
                      ),
    reason            TEXT NOT NULL CHECK (length(reason) <= 512),
    total_violations  INTEGER NOT NULL DEFAULT 0 CHECK (total_violations >= 0),
    student_name      TEXT NOT NULL CHECK (length(student_name) BETWEEN 1 AND 120),
    nisn              TEXT NOT NULL CHECK (length(nisn) BETWEEN 1 AND 40),
    subject           TEXT NOT NULL CHECK (length(subject) BETWEEN 1 AND 120),
    "timestamp"       TEXT NOT NULL,
    created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

INSERT INTO logs_0004_nullable (
    id, attempt_id, kind, reason, total_violations, student_name, nisn, subject,
    "timestamp", created_at
)
SELECT
    id, attempt_id, kind, reason, total_violations, student_name, nisn, subject,
    "timestamp", created_at
FROM logs
ORDER BY rowid;

DROP TABLE logs;

ALTER TABLE logs_0004_nullable RENAME TO logs;

CREATE INDEX idx_logs_created_at_id ON logs (created_at, id);
CREATE INDEX idx_logs_kind_created_at ON logs (kind, created_at);
CREATE INDEX idx_logs_attempt_id_created_at ON logs (attempt_id, created_at);

CREATE TRIGGER logs_reject_update
BEFORE UPDATE ON logs
BEGIN
    SELECT RAISE(ABORT, 'logs are append-only');
END;

CREATE TRIGGER logs_reject_delete
BEFORE DELETE ON logs
BEGIN
    SELECT RAISE(ABORT, 'logs are append-only');
END;
