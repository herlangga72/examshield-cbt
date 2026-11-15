#!/usr/bin/env bash
# Standalone schema validation for backend/migrations/0001_initial.sql.
#
# This intentionally does not use Cargo: it requires only the sqlite3 CLI and
# validates the SQLite-compatible SQL that Turso/libSQL will receive. The test
# creates a throwaway database, applies the migration, and proves the schema's
# constraints, indexes, singleton rules, append-only audit behavior, and the
# absence of seed rows or an incompatible live-attempt uniqueness rule.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MIGRATION="${SCRIPT_DIR}/../0001_initial.sql"

if ! command -v sqlite3 >/dev/null 2>&1; then
    echo "not ok - sqlite3 CLI is required" >&2
    exit 1
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT
DB="${TMP_DIR}/schema.db"

PASS=0
FAIL=0

pass() {
    PASS=$((PASS + 1))
    printf 'ok - %s\n' "$1"
}

fail() {
    FAIL=$((FAIL + 1))
    printf 'not ok - %s\n' "$1" >&2
}

sql() {
    sqlite3 -batch -noheader "${DB}" "$1"
}

assert_eq() {
    local desc="$1" expected="$2" actual="$3"
    if [ "${expected}" = "${actual}" ]; then
        pass "${desc}"
    else
        fail "${desc} (expected '${expected}', got '${actual}')"
    fi
}

expect_ok() {
    local desc="$1" statement="$2" output
    if output="$(sqlite3 -batch -bail -noheader "${DB}" "${statement}" 2>&1)"; then
        pass "${desc}"
    else
        fail "${desc} (unexpected rejection: ${output})"
    fi
}

expect_fail() {
    local desc="$1" statement="$2" output
    if output="$(sqlite3 -batch -bail -noheader "${DB}" "${statement}" 2>&1)"; then
        fail "${desc} (unexpected acceptance: ${output})"
    else
        pass "${desc}"
    fi
}

echo "sqlite3 $(sqlite3 --version | cut -d' ' -f1)"
echo "migration ${MIGRATION}"

if ! sqlite3 -batch -bail "${DB}" <"${MIGRATION}" >"${TMP_DIR}/apply.log" 2>&1; then
    echo "not ok - initial migration applies cleanly" >&2
    cat "${TMP_DIR}/apply.log" >&2
    exit 1
fi
pass "initial migration applies cleanly to an empty database"

# A raw re-application must fail so the version/checksum runner is the only
# path that can decide a migration is already applied.
if sqlite3 -batch -bail "${DB}" <"${MIGRATION}" >"${TMP_DIR}/reapply.log" 2>&1; then
    fail "raw re-application is rejected (migration must be versioned, not blindly replayed)"
else
    pass "raw re-application is rejected (migration must be versioned, not blindly replayed)"
fi

# No data migration, sample users, default credentials, or seed rows.
if grep -Eiq '(^|[[:space:]])insert[[:space:]]+into' "${MIGRATION}"; then
    fail "migration contains no INSERT statements"
else
    pass "migration contains no INSERT statements"
fi

for table in schema_migrations accounts exams attempts logs settings; do
    assert_eq "table ${table} exists" "1" \
        "$(sql "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='${table}';")"
done

assert_eq "audit update trigger exists" "1" \
    "$(sql "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name='logs_reject_update';")"
assert_eq "audit delete trigger exists" "1" \
    "$(sql "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name='logs_reject_delete';")"

for table in schema_migrations accounts exams attempts logs settings; do
    assert_eq "${table} starts empty" "0" "$(sql "SELECT count(*) FROM ${table};")"
done

# Column sets are part of the repository contract used by later Rust modules.
col() { sql "SELECT name FROM pragma_table_info('$1') ORDER BY name;" | paste -sd, -; }

assert_eq "accounts columns" \
    "active,created_at,id,password_hash,role,session_version,updated_at,username" \
    "$(col accounts)"
assert_eq "exams columns" \
    "created_at,date,duration,end_time,id,pin,start_time,subject,updated_at,url,uses_global_url" \
    "$(col exams)"
assert_eq "attempts columns" \
    "client_id,created_at,deadline,ended_at,exam_id,exit_reason,extended_ms,extension_count,id,last_extended_at,last_extension_reason,last_resume_at,last_unlock_at,last_violation_at,last_violation_reason,nisn,resume_after_extension,resume_count,started_at,status,strikes,student_name,subject,unlock_code,unlock_code_updated_at,unlock_count,updated_at,violations" \
    "$(col attempts)"
assert_eq "logs columns" \
    "attempt_id,created_at,id,kind,nisn,reason,student_name,subject,timestamp,total_violations" \
    "$(col logs)"
assert_eq "settings columns" \
    "created_at,google_form_url,id,initialized,updated_at,webhook_url" \
    "$(col settings)"
assert_eq "schema_migrations columns" "applied_at,checksum,version" \
    "$(col schema_migrations)"

# Exact index inventory, including keyset-pagination and log ordering indexes.
expected_indexes="idx_accounts_role_active,idx_attempts_created_at_id,idx_attempts_exam_id,idx_attempts_nisn_status,idx_attempts_status_deadline,idx_attempts_updated_at_id,idx_exams_created_at_id,idx_exams_date_start_time,idx_logs_attempt_id_created_at,idx_logs_created_at_id,idx_logs_kind_created_at,ux_accounts_username"
assert_eq "explicit index inventory" "${expected_indexes}" \
    "$(sql "SELECT name FROM sqlite_master WHERE type='index' AND name NOT LIKE 'sqlite_autoindex_%' ORDER BY name;" | paste -sd, -)"

assert_eq "username index is unique" "1" \
    "$(sql "SELECT \"unique\" FROM pragma_index_list('accounts') WHERE name='ux_accounts_username';")"
assert_eq "attempt keyset index is (updated_at,id)" "updated_at,id" \
    "$(sql "SELECT group_concat(name, ',') FROM (SELECT name FROM pragma_index_info('idx_attempts_updated_at_id') ORDER BY seqno);")"
assert_eq "log keyset index is (created_at,id)" "created_at,id" \
    "$(sql "SELECT group_concat(name, ',') FROM (SELECT name FROM pragma_index_info('idx_logs_created_at_id') ORDER BY seqno);")"
assert_eq "attempt status/deadline index is (status,deadline)" "status,deadline" \
    "$(sql "SELECT group_concat(name, ',') FROM (SELECT name FROM pragma_index_info('idx_attempts_status_deadline') ORDER BY seqno);")"

# No unique live-attempt rule and no partial index that could break the
# supported expiration/extension/resume transitions.
assert_eq "no unique index on attempts" "0" \
    "$(sql "SELECT count(*) FROM sqlite_master WHERE type='index' AND tbl_name='attempts' AND upper(COALESCE(sql, '')) LIKE '%UNIQUE%';")"
assert_eq "no partial index on attempts" "0" \
    "$(sql "SELECT count(*) FROM sqlite_master WHERE type='index' AND tbl_name='attempts' AND upper(COALESCE(sql, '')) LIKE '%WHERE%';")"

# Exam deletion must preserve attempt/log snapshots, so no cascade/SET NULL.
assert_eq "attempts have no foreign keys" "0" \
    "$(sql "SELECT count(*) FROM pragma_foreign_key_list('attempts');")"
assert_eq "logs have no foreign keys" "0" \
    "$(sql "SELECT count(*) FROM pragma_foreign_key_list('logs');")"

NOW='2026-11-15T13:50:00.000Z'
DEADLINE=1763214600000
ISO_PATTERN='[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9].[0-9][0-9][0-9]Z'
SUBJECT_121="$(printf 'x%.0s' $(seq 1 121))"
REASON_513="$(printf 'x%.0s' $(seq 1 513))"

# schema_migrations: versioned, checksummed, no duplicate versions.
expect_ok "schema_migrations accepts a version row" \
    "INSERT INTO schema_migrations (version, checksum) VALUES ('0001_initial', 'sha256-placeholder');"
expect_fail "schema_migrations rejects an empty version" \
    "INSERT INTO schema_migrations (version, checksum) VALUES ('  ', 'checksum');"
expect_fail "schema_migrations rejects an empty checksum" \
    "INSERT INTO schema_migrations (version, checksum) VALUES ('0002', '  ');"
expect_fail "schema_migrations rejects a duplicate version" \
    "INSERT INTO schema_migrations (version, checksum) VALUES ('0001_initial', 'other');"
assert_eq "schema_migrations stamps an ISO UTC applied_at" "1" \
    "$(sql "SELECT applied_at GLOB '${ISO_PATTERN}' FROM schema_migrations WHERE version='0001_initial';")"

# accounts: normalized unique usernames, role, active, session version.
expect_ok "account insert with normalized username" \
    "INSERT INTO accounts (id, username, password_hash, role) VALUES ('acc_1', 'teacher.one', 'argon2id-test-hash', 'teacher');"
expect_ok "account insert for a superadmin" \
    "INSERT INTO accounts (id, username, password_hash, role, active) VALUES ('acc_2', 'root.admin', 'argon2id-test-hash', 'superadmin', 0);"
assert_eq "account defaults active and session version" "1|0" \
    "$(sql "SELECT active || '|' || session_version FROM accounts WHERE id='acc_1';")"
assert_eq "account timestamps use ISO UTC format" "1" \
    "$(sql "SELECT (created_at GLOB '${ISO_PATTERN}') AND (updated_at GLOB '${ISO_PATTERN}') FROM accounts WHERE id='acc_1';")"
expect_fail "duplicate normalized username is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role) VALUES ('acc_3', 'teacher.one', 'hash', 'teacher');"
expect_fail "non-normalized uppercase username is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role) VALUES ('acc_3', 'Teacher.Two', 'hash', 'teacher');"
expect_fail "username with disallowed characters is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role) VALUES ('acc_3', 'bad/name', 'hash', 'teacher');"
expect_fail "username shorter than 3 characters is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role) VALUES ('acc_3', 'ab', 'hash', 'teacher');"
expect_fail "unknown role is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role) VALUES ('acc_3', 'valid.name', 'hash', 'student');"
expect_fail "active outside 0/1 is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role, active) VALUES ('acc_3', 'valid.name', 'hash', 'teacher', 2);"
expect_fail "negative session version is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role, session_version) VALUES ('acc_3', 'valid.name', 'hash', 'teacher', -1);"
expect_fail "empty account password hash is rejected" \
    "INSERT INTO accounts (id, username, password_hash, role) VALUES ('acc_3', 'valid.name', '', 'teacher');"

# exams: legacy regex validation, PIN policy, and URL/global-URL policy.
expect_ok "exam with empty URL uses the global form URL" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_1', 'Informatika', '2026-11-15', '07:00', '16:00', 60, '918273');"
expect_ok "exam with explicit URL disables global URL use" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin, url, uses_global_url) VALUES ('exam_2', 'Matematika', '2026-11-16', '08:00', '10:00', 120, '4821', 'https://example.test/form', 0);"
# The legacy contract only enforces HH:MM shape, not semantic ranges.
expect_ok "regex-shaped but semantically invalid time is accepted" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_3', 'Fisika', '2026-11-17', '25:99', '26:99', 1, '0000');"
assert_eq "exam defaults use_global_url and empty url" "1|" \
    "$(sql "SELECT uses_global_url || '|' || url FROM exams WHERE id='exam_1';")"
expect_fail "exam with 3-digit PIN is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 60, '123');"
expect_fail "exam with 7-digit PIN is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 60, '1234567');"
expect_fail "exam with non-digit PIN is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 60, '12ab');"
expect_fail "exam with zero duration is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 0, '1234');"
expect_fail "exam with duration above 600 is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 601, '1234');"
expect_fail "exam with non-ISO date is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', 'Kimia', '15-11-2026', '07:00', '08:00', 60, '1234');"
expect_fail "exam with short time is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', 'Kimia', '2026-11-15', '7:00', '08:00', 60, '1234');"
expect_fail "empty subject is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', '', '2026-11-15', '07:00', '08:00', 60, '1234');"
expect_fail "subject longer than 120 characters is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin) VALUES ('exam_4', '${SUBJECT_121}', '2026-11-15', '07:00', '08:00', 60, '1234');"
expect_fail "explicit URL with global URL use enabled is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin, url, uses_global_url) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 60, '1234', 'https://example.test/form', 1);"
expect_fail "empty URL with global URL use disabled is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin, url, uses_global_url) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 60, '1234', '', 0);"
expect_fail "uses_global_url outside 0/1 is rejected" \
    "INSERT INTO exams (id, subject, date, start_time, end_time, duration, pin, uses_global_url) VALUES ('exam_4', 'Kimia', '2026-11-15', '07:00', '08:00', 60, '1234', 2);"

# attempts: transitions and counters. Two active rows for one NISN prove the
# schema deliberately leaves live-attempt arbitration to Task D2.
expect_ok "active attempt insert" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, unlock_code, last_resume_at) VALUES ('att_1', 'exam_1', 'Informatika', 'Siswa Satu', 'NISN-1', 'client-device-01', 'active', '${NOW}', ${DEADLINE}, '654321', '${NOW}');"
expect_ok "second active attempt for same NISN is allowed by the schema" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, unlock_code, last_resume_at) VALUES ('att_2', 'exam_1', 'Informatika', 'Siswa Satu', 'NISN-1', 'client-device-02', 'active', '${NOW}', ${DEADLINE}, '123456', '${NOW}');"
expect_ok "expired transition row may exist without ended_at" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, last_resume_at) VALUES ('att_3', 'exam_1', 'Informatika', 'Siswa Dua', 'NISN-2', 'client-device-03', 'expired', '${NOW}', ${DEADLINE}, '${NOW}');"
assert_eq "attempt defaults counters" "0|0|0|0|0|0" \
    "$(sql "SELECT violations || '|' || strikes || '|' || unlock_count || '|' || resume_count || '|' || extension_count || '|' || extended_ms FROM attempts WHERE id='att_1';")"
assert_eq "attempt timestamps use ISO UTC format" "1" \
    "$(sql "SELECT (created_at GLOB '${ISO_PATTERN}') AND (updated_at GLOB '${ISO_PATTERN}') FROM attempts WHERE id='att_1';")"
expect_fail "undefined attempt status is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'paused', '${NOW}', ${DEADLINE}, '${NOW}');"
expect_fail "client id shorter than 8 characters is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'short', 'active', '${NOW}', ${DEADLINE}, '${NOW}');"
expect_fail "empty student name is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', '', 'NISN-3', 'client-device-04', 'active', '${NOW}', ${DEADLINE}, '${NOW}');"
expect_fail "unlock code with wrong length is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, unlock_code, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'active', '${NOW}', ${DEADLINE}, '12345', '${NOW}');"
expect_fail "non-digit unlock code is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, unlock_code, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'active', '${NOW}', ${DEADLINE}, '12ab56', '${NOW}');"
expect_fail "negative violation counter is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, violations, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'active', '${NOW}', ${DEADLINE}, -1, '${NOW}');"
expect_fail "non-positive deadline is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'active', '${NOW}', 0, '${NOW}');"
expect_fail "active attempt with ended_at is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, ended_at, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'active', '${NOW}', ${DEADLINE}, '${NOW}', '${NOW}');"
expect_fail "resume_after_extension outside 0/1 is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, resume_after_extension, last_resume_at) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'active', '${NOW}', ${DEADLINE}, 2, '${NOW}');"
expect_fail "missing last_resume_at is rejected" \
    "INSERT INTO attempts (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline) VALUES ('att_4', 'exam_1', 'Informatika', 'Siswa', 'NISN-3', 'client-device-04', 'active', '${NOW}', ${DEADLINE});"

# logs: append-only audit rows with snapshot fields.
expect_ok "log insert" \
    "INSERT INTO logs (id, attempt_id, kind, reason, total_violations, student_name, nisn, subject, \"timestamp\") VALUES ('log_1', 'att_1', 'violation', 'Membuka ujian dari perangkat lain', 1, 'Siswa Satu', 'NISN-1', 'Informatika', '15/11/2026, 20.50.00');"
assert_eq "log timestamp defaults to ISO UTC created_at" "1" \
    "$(sql "SELECT created_at GLOB '${ISO_PATTERN}' FROM logs WHERE id='log_1';")"
expect_fail "unknown log kind is rejected" \
    "INSERT INTO logs (id, attempt_id, kind, reason, student_name, nisn, subject, \"timestamp\") VALUES ('log_2', 'att_1', 'note', 'x', 'Siswa', 'NISN-1', 'Informatika', 'now');"
expect_fail "log reason longer than the audit bound is rejected" \
    "INSERT INTO logs (id, attempt_id, kind, reason, student_name, nisn, subject, \"timestamp\") VALUES ('log_2', 'att_1', 'violation', '${REASON_513}', 'Siswa', 'NISN-1', 'Informatika', 'now');"
expect_fail "negative total violation count is rejected" \
    "INSERT INTO logs (id, attempt_id, kind, reason, total_violations, student_name, nisn, subject, \"timestamp\") VALUES ('log_2', 'att_1', 'violation', 'x', -1, 'Siswa', 'NISN-1', 'Informatika', 'now');"
expect_fail "empty log student name is rejected" \
    "INSERT INTO logs (id, attempt_id, kind, reason, student_name, nisn, subject, \"timestamp\") VALUES ('log_2', 'att_1', 'violation', 'x', '', 'NISN-1', 'Informatika', 'now');"
expect_fail "log update is rejected (append-only)" \
    "UPDATE logs SET reason = 'changed' WHERE id='log_1';"
assert_eq "rejected log update left the row unchanged" "Membuka ujian dari perangkat lain" \
    "$(sql "SELECT reason FROM logs WHERE id='log_1';")"
expect_fail "log delete is rejected (append-only)" \
    "DELETE FROM logs WHERE id='log_1';"
assert_eq "rejected log delete left the row present" "1" \
    "$(sql "SELECT count(*) FROM logs WHERE id='log_1';")"

# settings: a singleton row at most, with no seeded row.
expect_ok "settings singleton insert" "INSERT INTO settings (id) VALUES ('portal');"
assert_eq "settings defaults are empty URLs and initialized" "|1" \
    "$(sql "SELECT google_form_url || '|' || initialized FROM settings WHERE id='portal';")"
assert_eq "settings timestamps use ISO UTC format" "1" \
    "$(sql "SELECT (created_at GLOB '${ISO_PATTERN}') AND (updated_at GLOB '${ISO_PATTERN}') FROM settings WHERE id='portal';")"
expect_fail "second settings singleton row is rejected" \
    "INSERT INTO settings (id) VALUES ('other');"
expect_fail "duplicate settings singleton row is rejected" \
    "INSERT INTO settings (id) VALUES ('portal');"
expect_fail "settings initialized outside 0/1 is rejected" \
    "INSERT INTO settings (id, initialized) VALUES ('portal2', 2);"

echo
echo "schema validation: ${PASS} passed, ${FAIL} failed"
if [ "${FAIL}" -ne 0 ]; then
    exit 1
fi
