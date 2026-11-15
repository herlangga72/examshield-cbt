-- ExamShield initial schema (Task B3, schema portion).
--
-- Target: empty Turso/libSQL database (SQLite-compatible SQL).
-- Scope: tables, constraints, and indexes only. This file intentionally does
-- not insert sample users, exams, settings rows, or known credentials. A
-- separate migration runner records schema_migrations rows and verifies
-- checksums; bootstrap of the first superadmin is a separate command.
--
-- Conventions:
--   * Persisted created/updated/ended timestamps are UTC ISO-8601 strings with
--     millisecond precision, e.g. 2026-11-15T13:50:00.000Z. Lexicographic
--     ordering therefore matches chronological ordering.
--   * Attempt deadlines are integer Unix milliseconds.
--   * Exam dates and times reproduce the legacy regex validation exactly:
--     YYYY-MM-DD and HH:MM. Semantic range checks (for example rejecting
--     25:99) stay in application validation, matching the captured contract.
--
-- Deliberate omissions:
--   * No foreign keys from attempts/logs to exams. Deleting an exam must keep
--     attempt and audit rows, including their snapshot subject. Cascades or
--     SET NULL would either erase audit context or reject the documented
--     delete behavior.
--   * No unique index enforcing one live attempt per NISN. The legacy
--     lifecycle supports expired-attempt replacement and extension/resume
--     transitions; the at-most-one-live-attempt invariant is enforced
--     atomically in Task D2 rather than by a schema rule that would reject a
--     supported transition.
--   * No seed rows and no default password/PIN values.

CREATE TABLE schema_migrations (
    version     TEXT PRIMARY KEY NOT NULL CHECK (length(trim(version)) > 0),
    checksum    TEXT NOT NULL CHECK (length(trim(checksum)) > 0),
    applied_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE accounts (
    id              TEXT PRIMARY KEY NOT NULL CHECK (length(trim(id)) > 0),
    -- Stored normalized: trimmed and lowercased before insert.
    username        TEXT NOT NULL,
    password_hash   TEXT NOT NULL CHECK (length(password_hash) > 0),
    role            TEXT NOT NULL CHECK (role IN ('teacher', 'superadmin')),
    active          INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    session_version INTEGER NOT NULL DEFAULT 0 CHECK (session_version >= 0),
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    CHECK (username = lower(trim(username))),
    CHECK (length(username) BETWEEN 3 AND 32),
    CHECK (username GLOB '[a-z0-9]*'),
    CHECK (username NOT GLOB '*[^a-z0-9._-]*')
);

CREATE UNIQUE INDEX ux_accounts_username ON accounts (username);
CREATE INDEX idx_accounts_role_active ON accounts (role, active);

CREATE TABLE exams (
    id               TEXT PRIMARY KEY NOT NULL CHECK (length(trim(id)) > 0),
    subject          TEXT NOT NULL CHECK (length(subject) BETWEEN 1 AND 120),
    date             TEXT NOT NULL CHECK (
                         length(date) = 10
                         AND date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
                     ),
    start_time       TEXT NOT NULL CHECK (start_time GLOB '[0-9][0-9]:[0-9][0-9]'),
    end_time         TEXT NOT NULL CHECK (end_time GLOB '[0-9][0-9]:[0-9][0-9]'),
    duration         INTEGER NOT NULL CHECK (duration BETWEEN 1 AND 600),
    pin              TEXT NOT NULL CHECK (
                         length(pin) BETWEEN 4 AND 6
                         AND pin NOT GLOB '*[^0-9]*'
                     ),
    url              TEXT NOT NULL DEFAULT '',
    uses_global_url  INTEGER NOT NULL DEFAULT 1 CHECK (uses_global_url IN (0, 1)),
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    -- The captured contract creates an empty URL with global URL use enabled,
    -- and a non-empty URL with global URL use disabled.
    CHECK (
        (url = '' AND uses_global_url = 1)
        OR (url <> '' AND uses_global_url = 0)
    )
);

CREATE INDEX idx_exams_date_start_time ON exams (date, start_time);
CREATE INDEX idx_exams_created_at_id ON exams (created_at, id);

CREATE TABLE attempts (
    id                       TEXT PRIMARY KEY NOT NULL CHECK (length(trim(id)) > 0),
    exam_id                  TEXT NOT NULL CHECK (length(trim(exam_id)) > 0),
    -- Snapshots: attempts remain readable after their exam is deleted.
    subject                  TEXT NOT NULL CHECK (length(subject) BETWEEN 1 AND 120),
    student_name             TEXT NOT NULL CHECK (length(student_name) BETWEEN 1 AND 120),
    nisn                     TEXT NOT NULL CHECK (length(nisn) BETWEEN 1 AND 40),
    client_id                TEXT NOT NULL CHECK (length(client_id) BETWEEN 8 AND 80),
    status                   TEXT NOT NULL CHECK (status IN ('active', 'finished', 'expired')),
    started_at               TEXT NOT NULL,
    deadline                 INTEGER NOT NULL CHECK (deadline > 0),
    violations              INTEGER NOT NULL DEFAULT 0 CHECK (violations >= 0),
    strikes                 INTEGER NOT NULL DEFAULT 0 CHECK (strikes >= 0),
    unlock_count            INTEGER NOT NULL DEFAULT 0 CHECK (unlock_count >= 0),
    unlock_code             TEXT CHECK (
                                unlock_code IS NULL
                                OR (
                                    length(unlock_code) = 6
                                    AND unlock_code NOT GLOB '*[^0-9]*'
                                )
                            ),
    unlock_code_updated_at  TEXT,
    last_unlock_at          TEXT,
    resume_count            INTEGER NOT NULL DEFAULT 0 CHECK (resume_count >= 0),
    last_resume_at          TEXT NOT NULL,
    last_violation_at       TEXT,
    last_violation_reason   TEXT CHECK (
                                last_violation_reason IS NULL
                                OR length(last_violation_reason) <= 200
                            ),
    ended_at                TEXT,
    exit_reason             TEXT CHECK (
                                exit_reason IS NULL
                                OR length(exit_reason) <= 200
                            ),
    extension_count         INTEGER NOT NULL DEFAULT 0 CHECK (extension_count >= 0),
    extended_ms             INTEGER NOT NULL DEFAULT 0 CHECK (extended_ms >= 0),
    last_extended_at        TEXT,
    last_extension_reason   TEXT CHECK (
                                last_extension_reason IS NULL
                                OR length(last_extension_reason) <= 200
                            ),
    resume_after_extension  INTEGER NOT NULL DEFAULT 0 CHECK (resume_after_extension IN (0, 1)),
    created_at              TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at              TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    -- An active row has not ended. Finished/expired rows may be transitioned
    -- in one write; application code sets ended_at where the contract expects
    -- it. This check only blocks the impossible active-with-ended state.
    CHECK (status <> 'active' OR ended_at IS NULL)
);

CREATE INDEX idx_attempts_nisn_status ON attempts (nisn, status);
CREATE INDEX idx_attempts_status_deadline ON attempts (status, deadline);
CREATE INDEX idx_attempts_updated_at_id ON attempts (updated_at, id);
CREATE INDEX idx_attempts_created_at_id ON attempts (created_at, id);
CREATE INDEX idx_attempts_exam_id ON attempts (exam_id);

CREATE TABLE logs (
    id                TEXT PRIMARY KEY NOT NULL CHECK (length(trim(id)) > 0),
    attempt_id        TEXT NOT NULL CHECK (length(trim(attempt_id)) > 0),
    kind              TEXT NOT NULL CHECK (
                          kind IN ('violation', 'unlock', 'unlock-code', 'exit', 'reload', 'expired', 'extend')
                      ),
    -- Human-readable reason; the API exposes this as violationType. Input
    -- reasons are bounded at 200 characters, but an extension audit entry
    -- prefixes the supplied reason, so the stored text may be longer.
    reason            TEXT NOT NULL CHECK (length(reason) <= 512),
    total_violations  INTEGER NOT NULL DEFAULT 0 CHECK (total_violations >= 0),
    -- Student and exam snapshots keep audit context after source rows change.
    student_name      TEXT NOT NULL CHECK (length(student_name) BETWEEN 1 AND 120),
    nisn              TEXT NOT NULL CHECK (length(nisn) BETWEEN 1 AND 40),
    subject           TEXT NOT NULL CHECK (length(subject) BETWEEN 1 AND 120),
    -- Legacy locale display string captured by the API contract; created_at
    -- is the machine-readable UTC timestamp.
    "timestamp"       TEXT NOT NULL,
    created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_logs_created_at_id ON logs (created_at, id);
CREATE INDEX idx_logs_kind_created_at ON logs (kind, created_at);
CREATE INDEX idx_logs_attempt_id_created_at ON logs (attempt_id, created_at);

-- Audit rows are append-only. Attempt mutations and their audit row are
-- committed in one transaction; allowing edits or deletes would weaken that
-- evidence.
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

CREATE TABLE settings (
    id               TEXT PRIMARY KEY NOT NULL CHECK (id = 'portal'),
    google_form_url  TEXT NOT NULL DEFAULT '',
    webhook_url      TEXT NOT NULL DEFAULT '',
    initialized      INTEGER NOT NULL DEFAULT 1 CHECK (initialized IN (0, 1)),
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
