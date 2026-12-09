-- ExamShield room-scoped audit reads without an attempts join.
--
-- Target: SQLite/libSQL-compatible Turso database after
-- 0006_supervision_policy.sql.
--
-- `logs` already snapshots `student_name`, `nisn`, and `subject`, so the exam
-- room is denormalized for the same reason: teacher dashboards filter audit
-- rows by room on every poll. The previous query joined `attempts` only to
-- test the room, which forced a primary-key probe per scanned log row and
-- could not use `idx_attempts_exam_room_status` while preserving newest-first
-- order. A room-leading index on `logs` turns the scoped read into a bounded
-- index range scan.
--
-- Existing rows are backfilled from their attempt. The room is normalized to
-- its canonical digit form because the old dashboard treated `"07"` and `"7"`
-- as the same room. Rows without an attempt (legacy audit documents) keep the
-- empty default and remain excluded from scoped reads.

ALTER TABLE logs
    ADD COLUMN exam_room TEXT NOT NULL DEFAULT ''
    CHECK (
        exam_room = ''
        OR (
            length(exam_room) BETWEEN 1 AND 10
            AND exam_room NOT GLOB '*[^0-9]*'
        )
    );

-- The append-only trigger rejects every update, so the backfill runs with the
-- guard temporarily removed and recreates the exact trigger afterwards.
DROP TRIGGER logs_reject_update;

UPDATE logs
   SET exam_room = COALESCE(
       (
           SELECT CASE
                      WHEN a.exam_room = '' THEN ''
                      ELSE CAST(CAST(a.exam_room AS INTEGER) AS TEXT)
                  END
             FROM attempts a
            WHERE a.id = logs.attempt_id
       ),
       ''
   );

CREATE TRIGGER logs_reject_update
BEFORE UPDATE ON logs
BEGIN
    SELECT RAISE(ABORT, 'logs are append-only');
END;

CREATE INDEX idx_logs_exam_room_created_at_id
    ON logs (exam_room, created_at, id);
