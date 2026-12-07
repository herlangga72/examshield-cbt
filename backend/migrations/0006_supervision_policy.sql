-- ExamShield editable supervision policy.
--
-- Target: SQLite/libSQL-compatible Turso database after 0005_exam_room.sql.
--
-- The singleton `settings` row stores the policy used by the Rust API and the
-- student proctoring client. Defaults match the former compile-time constants
-- in `backend/src/features/attempts/model.rs` and
-- `frontend/src/lib/features/exams/exam-policy.js`.

ALTER TABLE settings
    ADD COLUMN strikes_before_lockdown INTEGER NOT NULL DEFAULT 3
    CHECK (strikes_before_lockdown BETWEEN 1 AND 10);

ALTER TABLE settings
    ADD COLUMN away_ignore_ms INTEGER NOT NULL DEFAULT 1200
    CHECK (away_ignore_ms BETWEEN 0 AND 60000);

ALTER TABLE settings
    ADD COLUMN away_lock_ms INTEGER NOT NULL DEFAULT 6000
    CHECK (away_lock_ms BETWEEN 0 AND 300000 AND away_lock_ms > away_ignore_ms);

ALTER TABLE settings
    ADD COLUMN max_violation_reason_length INTEGER NOT NULL DEFAULT 200
    CHECK (max_violation_reason_length BETWEEN 50 AND 200);

ALTER TABLE settings
    ADD COLUMN attempt_resume_grace_ms INTEGER NOT NULL DEFAULT 1500
    CHECK (attempt_resume_grace_ms BETWEEN 0 AND 10000);

ALTER TABLE settings
    ADD COLUMN violation_dedupe_ms INTEGER NOT NULL DEFAULT 3000
    CHECK (violation_dedupe_ms BETWEEN 0 AND 60000);
