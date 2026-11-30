-- ExamShield exam room tracking for student attempts and teacher room assignments.
--
-- Target: SQLite/libSQL-compatible Turso database after 0004_nullable_legacy_logs.sql.
--
-- Adds a numeric-only `exam_room` column to `attempts` and an `assigned_room`
-- column to `accounts` so superadmins can assign each teacher/proctor account
-- to a specific exam room and enforce server-side room isolation. Legacy rows
-- default to `''`.

ALTER TABLE attempts
    ADD COLUMN exam_room TEXT NOT NULL DEFAULT ''
    CHECK (
        exam_room = ''
        OR (
            length(exam_room) BETWEEN 1 AND 10
            AND exam_room NOT GLOB '*[^0-9]*'
        )
    );

CREATE INDEX idx_attempts_exam_room_status ON attempts (exam_room, status);

ALTER TABLE accounts
    ADD COLUMN assigned_room TEXT NOT NULL DEFAULT ''
    CHECK (
        assigned_room = ''
        OR (
            length(assigned_room) BETWEEN 1 AND 10
            AND assigned_room NOT GLOB '*[^0-9]*'
        )
    );
