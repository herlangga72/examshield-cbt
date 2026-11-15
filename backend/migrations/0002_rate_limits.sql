-- ExamShield shared rate-limit buckets (Task C1 security release gate).
--
-- Target: SQLite/libSQL-compatible Turso database after 0001_initial.sql.
--
-- These rows are deliberately opaque. The bucket identity is an HMAC-SHA256
-- digest (lowercase hex) over the scope and canonical identity parts, keyed by
-- a deployment secret. Neither client addresses, normalized usernames, exam
-- identifiers, attempt identifiers, nor PINs are stored, and no such input is
-- interpolated into SQL.
--
-- Windows are absolute and aligned to Unix epoch boundaries per policy, for
-- example a 10-minute window starts at floor(now_ms / 600000) * 600000. This
-- makes reset instants identical across service instances instead of being
-- relative to the first request observed by one process.
--
-- Deliberate omissions:
--   * No foreign keys. A bucket is independent of an account, exam, or attempt.
--   * No scope column. The scope is inside the keyed digest, so a row reveals
--     only that some bucket exists and how many attempts it counted.
--   * No raw identity columns and no plaintext PIN or password material.
--   * No triggers. Cleanup is an explicit bounded delete from the limiter.
--
-- The migration runner registry is intentionally not modified in this scoped
-- change; production wiring appends this version to the reviewed set.

CREATE TABLE rate_limit_buckets (
    -- HMAC-SHA256 bucket identity, 64 lowercase hexadecimal characters.
    bucket_hash     TEXT PRIMARY KEY NOT NULL CHECK (
                        length(bucket_hash) = 64
                        AND bucket_hash GLOB '[0-9a-f]*'
                        AND bucket_hash NOT GLOB '*[^0-9a-f]*'
                    ),
    -- Absolute Unix milliseconds. The window end is start + policy window.
    window_start_ms INTEGER NOT NULL CHECK (window_start_ms >= 0),
    window_end_ms   INTEGER NOT NULL CHECK (window_end_ms > window_start_ms),
    -- Monotonic count within the current fixed window, including denied
    -- attempts. Saturating application logic may cap growth in the future.
    hits            INTEGER NOT NULL CHECK (hits >= 0),
    -- Last update time, used for operations and diagnostics. No identity.
    updated_at_ms   INTEGER NOT NULL CHECK (updated_at_ms >= window_start_ms)
);

-- Bounded expiry cleanup selects the oldest expired rows first.
CREATE INDEX idx_rate_limit_buckets_window_end
    ON rate_limit_buckets (window_end_ms);
