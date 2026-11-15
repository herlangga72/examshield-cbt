-- ExamShield monotonic monitoring revision (Task E1 clock-regression follow-up).
--
-- Target: SQLite/libSQL-compatible Turso database after 0001_initial.sql and
-- 0002_rate_limits.sql.
--
-- The committed monitoring feed pages on the application supplied `updated_at`
-- wall clock. If the host clock is equal to or earlier than a captured
-- watermark, a later write can be invisible to `GET /api/attempts`. This
-- migration adds a database-assigned revision that increases on every insert
-- and update, independent of the wall clock.
--
-- Properties:
--   * `attempts.revision` is assigned by triggers, never by the application.
--   * A single counter row assigns strictly increasing values inside SQLite's
--     serialized write transaction, so no two writes share a revision.
--   * Rolling back a write also rolls back the counter increment.
--   * Existing rows start at revision 0; the first write to each row gives it a
--     value above every previous write.
--   * A delta reader captures `MAX(revision)` as an inclusive upper bound and
--     paginates `(revision, id)`. A write committed after that capture gets a
--     higher revision and is delivered by the next delta, even when its
--     `updated_at` regressed or is identical.
--
-- Deletion semantics:
--   * Attempts are retained as exam/audit context after their exam is deleted.
--     A hard delete would remove the row without leaving a revision tombstone,
--     so a reader could not tell that a previously delivered row disappeared.
--     This migration therefore rejects direct attempt deletion. If retention
--     policy ever requires deleting attempts, add a durable tombstone ledger
--     before relaxing this trigger.
--
-- Performance:
--   * Each accepted attempt insert/update performs one extra indexed counter
--     update and one primary-key update. Writes are already serialized by
--     SQLite, so the counter is not a new contention point.
--   * `idx_attempts_revision_id` supports the bounded revision page and the
--     `MAX(revision)` capture.
--
-- The migration runner registry is intentionally not modified in this scoped
-- change; integration appends this version to the reviewed set.

ALTER TABLE attempts
    ADD COLUMN revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0);

CREATE TABLE monitoring_revision (
    -- Exactly one counter row. Keeping the value in a table means the counter
    -- participates in the same transaction as the row mutation.
    id       INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    revision INTEGER NOT NULL CHECK (revision >= 0)
);

INSERT INTO monitoring_revision (id, revision) VALUES (1, 0);

-- Inserts receive their revision after the row exists. The inner update fires
-- the update trigger below only when recursive triggers are enabled; that
-- trigger's `NEW.revision <= OLD.revision` guard makes the inner write a no-op
-- in either mode.
CREATE TRIGGER attempts_assign_revision_after_insert
AFTER INSERT ON attempts
BEGIN
    UPDATE monitoring_revision
       SET revision = revision + 1
     WHERE id = 1;

    UPDATE attempts
       SET revision = (SELECT revision FROM monitoring_revision WHERE id = 1)
     WHERE id = NEW.id;
END;

-- The revision is trigger-owned. A caller may not move it directly: only the
-- trigger assignment below, which writes exactly the counter's new value, is
-- allowed. This keeps every later assignment strictly above earlier ones.
CREATE TRIGGER attempts_reject_revision_edit
BEFORE UPDATE OF revision ON attempts
WHEN NEW.revision <> OLD.revision
 AND NOT (
     NEW.revision > OLD.revision
     AND NEW.revision = (SELECT revision FROM monitoring_revision WHERE id = 1)
 )
BEGIN
    SELECT RAISE(ABORT, 'attempts.revision is assigned by the database');
END;

-- Every application update gets a fresh revision. The guard avoids a bump for
-- the trigger's own assignment, which sets a value above the old one.
CREATE TRIGGER attempts_assign_revision_after_update
AFTER UPDATE ON attempts
WHEN NEW.revision <= OLD.revision
BEGIN
    UPDATE monitoring_revision
       SET revision = revision + 1
     WHERE id = 1;

    UPDATE attempts
       SET revision = (SELECT revision FROM monitoring_revision WHERE id = 1)
     WHERE id = NEW.id;
END;

-- Attempts carry audit context and are retained for the teacher monitoring
-- window and logs. Rejecting deletes keeps a revision watermark honest: a row
-- can never vanish without a tombstone.
CREATE TRIGGER attempts_reject_delete
BEFORE DELETE ON attempts
BEGIN
    SELECT RAISE(ABORT, 'attempts are retained for monitoring and audit');
END;

CREATE INDEX idx_attempts_revision_id ON attempts (revision, id);
