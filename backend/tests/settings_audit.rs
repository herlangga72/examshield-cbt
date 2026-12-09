//! Task E2 settings and audit-log repository contract tests.
//!
//! These tests exercise the SQL-backed settings and audit-log repositories and
//! their application services against an isolated local libSQL file database.
//! They never read `.env`, connect to Turso, perform network requests, deliver
//! webhooks, or touch a deployed service.
//!
//! `backend/src/lib.rs` and the shared router are owned by other tasks, so the
//! production modules are included with `#[path]` and the shared `auth` and
//! `storage` modules are re-exported from the compiled library. The coordinator
//! can add `pub mod settings;` and `pub mod audit;` to `lib.rs` and mount the
//! services without changing these tests.
//!
//! Coverage:
//! - default settings when no `portal` row exists, and persistence across
//!   independent repository instances;
//! - teacher webhook update/clear with the HTTPS Apps Script allowlist;
//! - superadmin global Google Form URL update/clear with http/https validation;
//! - exact contract projections and safe camelCase serialization;
//! - `/api/logs` limit parsing/clamping and newest-first ordering;
//! - `/teacher/violations` truncation at the legacy 500-row limit;
//! - role guards on the application services (401 teacher, 403 superadmin).

#![cfg(feature = "test-local")]
#![allow(dead_code, unused_imports)]

mod auth {
    pub use examshield_backend::auth::*;
}

mod storage {
    pub use examshield_backend::storage::*;
}

#[path = "../src/audit/mod.rs"]
mod audit;
#[path = "../src/features/settings/mod.rs"]
mod settings;

use audit::{
    clamp_log_limit, AuditError, AuditLogPage, AuditRepository, AuditService, ViolationsLogPage,
    DEFAULT_LOG_LIMIT, MAX_LOG_LIMIT, MIN_LOG_LIMIT, VIOLATIONS_PAGE_LOG_LIMIT,
};
use auth::{Role, SessionUser};
use serde_json::json;
use settings::{
    validate_google_form_url, validate_supervision_policy, validate_webhook_url,
    AdminFormSettingsPage, AdminSettingsPage, SettingsError, SettingsPage, SettingsRepository,
    SettingsService, SupervisionPolicy,
};
use std::path::{Path, PathBuf};
use storage::{run_embedded_migrations, SqlValue, Store};
use tempfile::TempDir;

const VALID_WEBHOOK: &str = "https://script.google.com/macros/s/AKfycb-example/exec";
const VALID_FORM: &str = "https://docs.google.com/forms/d/e/example/viewform";
const INVALID_WEBHOOK_MESSAGE: &str =
    "URL webhook harus berupa https://script.google.com/macros/... dari Apps Script.";
const INVALID_FORM_MESSAGE: &str = "URL Google Form tidak valid.";
const TEACHER_DENIED_MESSAGE: &str = "Akses guru diperlukan.";
const SUPERADMIN_DENIED_MESSAGE: &str = "Akses superadmin diperlukan.";

async fn open_migrated(path: &Path) -> Store {
    let store = Store::open_local(path)
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    store
}

async fn fixture() -> (TempDir, PathBuf, Store) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("settings-audit.db");
    let store = open_migrated(&path).await;
    (dir, path, store)
}

fn teacher_user() -> SessionUser {
    SessionUser {
        id: "teacher-1".to_owned(),
        username: "guru".to_owned(),
        role: Role::Teacher,
        assigned_room: String::new(),
    }
}

fn superadmin_user() -> SessionUser {
    SessionUser {
        id: "admin-1".to_owned(),
        username: "admin".to_owned(),
        role: Role::Superadmin,
        assigned_room: String::new(),
    }
}

fn teacher_in_room(room: &str) -> SessionUser {
    SessionUser {
        assigned_room: room.to_owned(),
        ..teacher_user()
    }
}

// ---------------------------------------------------------------------------
// Settings defaults and persistence
// ---------------------------------------------------------------------------

#[tokio::test]
async fn missing_settings_row_returns_legacy_defaults() {
    let (_dir, _path, store) = fixture().await;
    let repository = SettingsRepository::new(store);

    let settings = repository.get().await.expect("read defaults");
    assert_eq!(settings.google_form_url, "");
    assert_eq!(settings.webhook_url, "");
    assert_eq!(settings.policy, SupervisionPolicy::default());
    assert!(settings.initialized);
    assert!(
        settings.updated_at.ends_with('Z') && settings.updated_at.contains('T'),
        "default updatedAt must be a UTC ISO timestamp: {}",
        settings.updated_at
    );
}

#[tokio::test]
async fn policy_defaults_and_updates_persist_without_touching_urls() {
    let (_dir, path, store) = fixture().await;
    let repository = SettingsRepository::new(store);

    assert_eq!(
        repository.get_policy().await.expect("default policy"),
        SupervisionPolicy::default()
    );

    repository
        .update_webhook_url(VALID_WEBHOOK)
        .await
        .expect("store webhook");
    repository
        .update_google_form_url(VALID_FORM)
        .await
        .expect("store form url");

    let policy = SupervisionPolicy {
        strikes_before_lockdown: 5,
        away_ignore_ms: 800,
        away_lock_ms: 4_000,
        max_violation_reason_length: 120,
        attempt_resume_grace_ms: 2_000,
        violation_dedupe_ms: 5_000,
    };
    let updated = repository
        .update_policy(policy)
        .await
        .expect("store policy");
    assert_eq!(updated.policy, policy);
    assert_eq!(updated.webhook_url, VALID_WEBHOOK);
    assert_eq!(updated.google_form_url, VALID_FORM);

    let reopened = SettingsRepository::new(open_migrated(&path).await);
    assert_eq!(
        reopened.get_policy().await.expect("persisted policy"),
        policy
    );

    // URL updates must not reset the policy.
    reopened
        .update_webhook_url("")
        .await
        .expect("clear webhook");
    assert_eq!(
        reopened.get_policy().await.expect("policy survives"),
        policy
    );
}

#[tokio::test]
async fn repository_rejects_invalid_policy_without_writing() {
    let (_dir, _path, store) = fixture().await;
    let repository = SettingsRepository::new(store);
    // Seed the singleton row so `updated_at` is a persisted value. For a
    // missing row `get()` returns a fresh wall-clock timestamp, which would
    // make comparing two reads flaky even though nothing was written.
    repository
        .update_policy(SupervisionPolicy::default())
        .await
        .expect("seed policy");
    let before = repository.get().await.expect("read settings");

    for policy in [
        SupervisionPolicy {
            strikes_before_lockdown: 0,
            ..SupervisionPolicy::default()
        },
        SupervisionPolicy {
            away_lock_ms: 1_000,
            away_ignore_ms: 2_000,
            ..SupervisionPolicy::default()
        },
        SupervisionPolicy {
            max_violation_reason_length: 10,
            ..SupervisionPolicy::default()
        },
    ] {
        assert_eq!(
            validate_supervision_policy(policy),
            Err(SettingsError::InvalidPolicy)
        );
        assert_eq!(
            repository.update_policy(policy).await.expect_err("invalid"),
            SettingsError::InvalidPolicy
        );
    }

    assert_eq!(repository.get().await.expect("unchanged"), before);
}

#[tokio::test]
async fn settings_updates_persist_across_independent_connections() {
    let (_dir, path, store) = fixture().await;
    let repository = SettingsRepository::new(store);
    repository
        .update_webhook_url(VALID_WEBHOOK)
        .await
        .expect("store webhook");
    repository
        .update_google_form_url(VALID_FORM)
        .await
        .expect("store form url");

    let reopened = open_migrated(&path).await;
    let persisted = SettingsRepository::new(reopened)
        .get()
        .await
        .expect("read persisted settings");
    assert_eq!(persisted.webhook_url, VALID_WEBHOOK);
    assert_eq!(persisted.google_form_url, VALID_FORM);
    assert!(persisted.initialized);

    // Empty strings clear, matching the legacy routes.
    let repository = SettingsRepository::new(open_migrated(&path).await);
    repository
        .update_webhook_url("   ")
        .await
        .expect("clear webhook");
    repository
        .update_google_form_url("")
        .await
        .expect("clear form");
    let cleared = repository.get().await.expect("read cleared settings");
    assert_eq!(cleared.webhook_url, "");
    assert_eq!(cleared.google_form_url, "");
}

#[tokio::test]
async fn webhook_and_form_updates_do_not_overwrite_each_other() {
    let (_dir, _path, store) = fixture().await;
    let repository = SettingsRepository::new(store);

    repository
        .update_google_form_url(VALID_FORM)
        .await
        .expect("store form url");
    repository
        .update_webhook_url(VALID_WEBHOOK)
        .await
        .expect("store webhook");

    let settings = repository.get().await.expect("read settings");
    assert_eq!(settings.google_form_url, VALID_FORM);
    assert_eq!(settings.webhook_url, VALID_WEBHOOK);
}

// ---------------------------------------------------------------------------
// Webhook allowlist
// ---------------------------------------------------------------------------

#[test]
fn webhook_allowlist_accepts_only_apps_script_macros() {
    assert_eq!(
        validate_webhook_url(VALID_WEBHOOK),
        Ok(VALID_WEBHOOK.to_owned())
    );
    assert_eq!(
        validate_webhook_url("  https://script.google.com/macros/s/x/exec?token=1  "),
        Ok("https://script.google.com/macros/s/x/exec?token=1".to_owned())
    );
    // Host matching is ASCII case-insensitive, like WHATWG hostname parsing.
    assert_eq!(
        validate_webhook_url("HTTPS://SCRIPT.GOOGLE.COM/macros/s/x/exec"),
        Ok("HTTPS://SCRIPT.GOOGLE.COM/macros/s/x/exec".to_owned())
    );
}

#[test]
fn webhook_allowlist_rejects_unsafe_urls() {
    for invalid in [
        "http://script.google.com/macros/s/x/exec",
        "https://script.google.com.evil.example/macros/s/x/exec",
        "https://script.google.com@evil.example/macros/s/x/exec",
        "https://script.google.com:8443/macros/s/x/exec",
        "https://script.google.com:443/macros/s/x/exec",
        "https://script.google.com/macros",
        "https://script.google.com/macrosx/s/x/exec",
        "https://script.google.com/",
        "https://script.google.com/not-macros/x",
        "https://evil.example/macros/s/x/exec",
        "ftp://script.google.com/macros/s/x/exec",
        "script.google.com/macros/s/x/exec",
        "//script.google.com/macros/s/x/exec",
        "https://script.google.com\\@evil.example/macros/s/x/exec",
    ] {
        let error = validate_webhook_url(invalid).expect_err(invalid);
        assert_eq!(error, SettingsError::InvalidWebhookUrl, "{invalid}");
        assert_eq!(error.status(), 400);
        assert_eq!(error.message(), INVALID_WEBHOOK_MESSAGE);
    }

    assert_eq!(validate_webhook_url(""), Ok(String::new()));
    assert_eq!(validate_webhook_url("   "), Ok(String::new()));
}

#[tokio::test]
async fn repository_rejects_invalid_webhook_without_writing() {
    let (_dir, _path, store) = fixture().await;
    let repository = SettingsRepository::new(store);

    let error = repository
        .update_webhook_url("https://evil.example/macros/s/x/exec")
        .await
        .expect_err("reject invalid webhook");
    assert_eq!(error, SettingsError::InvalidWebhookUrl);
    assert_eq!(repository.get().await.expect("read").webhook_url, "");
}

// ---------------------------------------------------------------------------
// Global Google Form URL
// ---------------------------------------------------------------------------

#[test]
fn google_form_url_allows_empty_http_and_https_only() {
    assert_eq!(validate_google_form_url(""), Ok(String::new()));
    assert_eq!(validate_google_form_url("  "), Ok(String::new()));
    assert_eq!(
        validate_google_form_url(VALID_FORM),
        Ok(VALID_FORM.to_owned())
    );
    assert_eq!(
        validate_google_form_url("http://forms.example.test/form"),
        Ok("http://forms.example.test/form".to_owned())
    );
    assert_eq!(
        validate_google_form_url("  https://docs.google.com/forms/d/e/x/viewform  "),
        Ok("https://docs.google.com/forms/d/e/x/viewform".to_owned())
    );

    for invalid in [
        "not a url",
        "docs.google.com/forms/d/e/x/viewform",
        "ftp://docs.google.com/forms/d/e/x/viewform",
        "https://",
        "https:///missing-host",
        "https://docs.google.com/forms/d/e/a b/viewform",
        "https://docs.google.com/forms/d/e/x\\viewform",
    ] {
        let error = validate_google_form_url(invalid).expect_err(invalid);
        assert_eq!(error, SettingsError::InvalidGoogleFormUrl, "{invalid}");
        assert_eq!(error.status(), 400);
        assert_eq!(error.message(), INVALID_FORM_MESSAGE);
    }
}

#[tokio::test]
async fn repository_rejects_invalid_global_form_url_without_writing() {
    let (_dir, _path, store) = fixture().await;
    let repository = SettingsRepository::new(store);

    let error = repository
        .update_google_form_url("ftp://example.test/form")
        .await
        .expect_err("reject invalid form url");
    assert_eq!(error, SettingsError::InvalidGoogleFormUrl);
    assert_eq!(repository.get().await.expect("read").google_form_url, "");
}

// ---------------------------------------------------------------------------
// Contract projections and serialization
// ---------------------------------------------------------------------------

#[tokio::test]
async fn service_projects_exact_contract_shapes() {
    let (_dir, _path, store) = fixture().await;
    let service = SettingsService::new(SettingsRepository::new(store));
    let teacher = teacher_user();
    let admin = superadmin_user();

    service
        .update_webhook(Some(&teacher), &json!({ "webhookUrl": VALID_WEBHOOK }))
        .await
        .expect("teacher updates webhook");
    service
        .update_google_form(Some(&admin), &json!({ "googleFormUrl": VALID_FORM }))
        .await
        .expect("superadmin updates form url");

    let teacher_page = service
        .get_teacher(Some(&teacher))
        .await
        .expect("teacher settings");
    assert_eq!(teacher_page.settings.webhook_url, VALID_WEBHOOK);
    assert_eq!(teacher_page.settings.google_form_url, VALID_FORM);
    assert!(teacher_page.settings.initialized);
    let teacher_json = serde_json::to_value(&teacher_page).expect("serialize teacher page");
    assert_eq!(teacher_json["settings"]["webhookUrl"], VALID_WEBHOOK);
    assert_eq!(teacher_json["settings"]["googleFormUrl"], VALID_FORM);
    assert_eq!(teacher_json["settings"]["initialized"], true);
    assert!(teacher_json["settings"]["updatedAt"].is_string());

    let admin_page = service
        .get_admin(Some(&admin))
        .await
        .expect("admin settings");
    let admin_json = serde_json::to_value(&admin_page).expect("serialize admin page");
    assert_eq!(admin_json["settings"]["googleFormUrl"], VALID_FORM);
    assert_eq!(admin_json["settings"]["webhookUrl"], VALID_WEBHOOK);
    assert_eq!(admin_json["settings"].as_object().map(|o| o.len()), Some(2));
    assert!(admin_json["settings"].get("initialized").is_none());
    assert!(admin_json["settings"].get("updatedAt").is_none());

    let update_json = serde_json::to_value(
        service
            .update_google_form(Some(&admin), &json!({ "googleFormUrl": VALID_FORM }))
            .await
            .expect("admin form update"),
    )
    .expect("serialize admin form page");
    assert_eq!(update_json["settings"]["googleFormUrl"], VALID_FORM);
    assert_eq!(
        update_json["settings"].as_object().map(|o| o.len()),
        Some(1)
    );
    assert!(update_json["settings"].get("webhookUrl").is_none());
}

// ---------------------------------------------------------------------------
// Role guards and request-body coercion
// ---------------------------------------------------------------------------

#[tokio::test]
async fn settings_services_enforce_role_guards() {
    let (_dir, _path, store) = fixture().await;
    let service = SettingsService::new(SettingsRepository::new(store));
    let teacher = teacher_user();
    let admin = superadmin_user();

    assert_eq!(
        service.get_teacher(None).await.expect_err("anonymous"),
        SettingsError::TeacherRequired
    );
    assert_eq!(
        service
            .update_webhook(None, &json!({ "webhookUrl": "" }))
            .await
            .expect_err("anonymous update"),
        SettingsError::TeacherRequired
    );
    assert_eq!(
        service
            .get_teacher(None)
            .await
            .expect_err("anonymous")
            .message(),
        TEACHER_DENIED_MESSAGE
    );

    // Superadmins satisfy the teacher guard.
    service
        .get_teacher(Some(&admin))
        .await
        .expect("superadmin may read teacher settings");

    assert_eq!(
        service
            .get_admin(Some(&teacher))
            .await
            .expect_err("teacher"),
        SettingsError::SuperadminRequired
    );
    assert_eq!(
        service
            .update_google_form(Some(&teacher), &json!({ "googleFormUrl": VALID_FORM }))
            .await
            .expect_err("teacher update"),
        SettingsError::SuperadminRequired
    );
    assert_eq!(
        service
            .get_admin(Some(&teacher))
            .await
            .expect_err("teacher")
            .message(),
        SUPERADMIN_DENIED_MESSAGE
    );
}

#[tokio::test]
async fn settings_service_coerces_json_values_like_the_legacy_route() {
    let (_dir, _path, store) = fixture().await;
    let service = SettingsService::new(SettingsRepository::new(store));
    let teacher = teacher_user();

    // Missing field clears, matching `String(body.webhookUrl ?? '')`.
    let cleared = service
        .update_webhook(Some(&teacher), &json!({}))
        .await
        .expect("missing webhook clears");
    assert_eq!(cleared.settings.webhook_url, "");

    // JSON null also clears.
    let cleared = service
        .update_webhook(Some(&teacher), &json!({ "webhookUrl": null }))
        .await
        .expect("null webhook clears");
    assert_eq!(cleared.settings.webhook_url, "");

    // Non-string values are stringified before the allowlist check, so a
    // number is rejected rather than silently accepted.
    assert_eq!(
        service
            .update_webhook(Some(&teacher), &json!({ "webhookUrl": 123 }))
            .await
            .expect_err("number webhook"),
        SettingsError::InvalidWebhookUrl
    );
}

// ---------------------------------------------------------------------------
// Audit log limit parsing and ordering
// ---------------------------------------------------------------------------

#[test]
fn log_limit_clamping_matches_the_legacy_route() {
    assert_eq!(DEFAULT_LOG_LIMIT, 200);
    assert_eq!(MIN_LOG_LIMIT, 1);
    assert_eq!(MAX_LOG_LIMIT, 1_000);
    assert_eq!(VIOLATIONS_PAGE_LOG_LIMIT, 500);

    assert_eq!(clamp_log_limit(None), 200);
    assert_eq!(clamp_log_limit(Some("")), 1);
    assert_eq!(clamp_log_limit(Some("   ")), 1);
    assert_eq!(clamp_log_limit(Some("abc")), 200);
    assert_eq!(clamp_log_limit(Some("NaN")), 200);
    assert_eq!(clamp_log_limit(Some("Infinity")), 200);
    assert_eq!(clamp_log_limit(Some("-Infinity")), 200);
    assert_eq!(clamp_log_limit(Some("0")), 1);
    assert_eq!(clamp_log_limit(Some("-4")), 1);
    assert_eq!(clamp_log_limit(Some("1.9")), 1);
    assert_eq!(clamp_log_limit(Some("12.9")), 12);
    assert_eq!(clamp_log_limit(Some(" 5 ")), 5);
    assert_eq!(clamp_log_limit(Some("1e3")), 1_000);
    assert_eq!(clamp_log_limit(Some("5000")), 1_000);
    assert_eq!(clamp_log_limit(Some("0x10")), 16);
    assert_eq!(clamp_log_limit(Some("0b11")), 3);
    assert_eq!(clamp_log_limit(Some("0o7")), 7);
}

#[allow(clippy::too_many_arguments)]
async fn insert_log(
    store: &Store,
    id: &str,
    created_at: &str,
    kind: &str,
    reason: &str,
    total_violations: i64,
    attempt_id: &str,
    student_name: &str,
) {
    store
        .execute(
            "INSERT INTO logs (\
                 id, attempt_id, kind, reason, total_violations, student_name, \
                 nisn, subject, \"timestamp\", created_at, exam_room\
             ) VALUES (\
                 ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
                 COALESCE((\
                     SELECT CASE WHEN a.exam_room = '' THEN '' \
                                 ELSE CAST(CAST(a.exam_room AS INTEGER) AS TEXT) END \
                       FROM attempts a WHERE a.id = ?2\
                 ), '')\
             )",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(attempt_id.to_owned()),
                SqlValue::Text(kind.to_owned()),
                SqlValue::Text(reason.to_owned()),
                SqlValue::Integer(total_violations),
                SqlValue::Text(student_name.to_owned()),
                SqlValue::Text("0099999999".to_owned()),
                SqlValue::Text("Matematika".to_owned()),
                SqlValue::Text("15/11/2026, 21.30.00".to_owned()),
                SqlValue::Text(created_at.to_owned()),
            ],
        )
        .await
        .expect("insert audit row");
}

async fn insert_attempt(store: &Store, id: &str, exam_room: &str) {
    store
        .execute(
            "INSERT INTO attempts (\
                 id, exam_id, subject, student_name, nisn, client_id, exam_room, status, \
                 started_at, deadline, last_resume_at, created_at, updated_at\
             ) VALUES (?1, 'exam-1', 'Matematika', 'Budi', '0099999999', ?2, ?3, 'active', \
                       ?4, 1000, ?4, ?4, ?4)",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(format!("device-{id}")),
                SqlValue::Text(exam_room.to_owned()),
                SqlValue::Text("2026-11-15T10:00:00.000Z".to_owned()),
            ],
        )
        .await
        .expect("insert attempt");
}

#[tokio::test]
async fn audit_logs_are_newest_first_and_map_exact_fields() {
    let (_dir, _path, store) = fixture().await;
    insert_log(
        &store,
        "log-old",
        "2026-11-15T10:00:00.000Z",
        "violation",
        "Pindah tab",
        2,
        "attempt-1",
        "Budi",
    )
    .await;
    insert_log(
        &store,
        "log-new",
        "2026-11-15T12:00:00.000Z",
        "unlock",
        "Kode buka",
        0,
        "attempt-2",
        "Siti",
    )
    .await;
    insert_log(
        &store,
        "log-mid",
        "2026-11-15T11:00:00.000Z",
        "extend",
        "Waktu ditambah 10 menit",
        1,
        "attempt-3",
        "Andi",
    )
    .await;

    let repository = AuditRepository::new(store);
    let page = repository.list_page(None).await.expect("list logs");
    assert_eq!(page.limit, 200);
    let ids: Vec<&str> = page.logs.iter().map(|log| log.id.as_str()).collect();
    assert_eq!(ids, vec!["log-new", "log-mid", "log-old"]);

    let newest = &page.logs[0];
    assert_eq!(newest.created_at, "2026-11-15T12:00:00.000Z");
    assert_eq!(newest.timestamp, "15/11/2026, 21.30.00");
    assert_eq!(newest.student_name, "Siti");
    assert_eq!(newest.nisn, "0099999999");
    assert_eq!(newest.subject, "Matematika");
    assert_eq!(newest.violation_type, "Kode buka");
    assert_eq!(newest.total_violations, 0);
    assert_eq!(newest.kind.as_deref(), Some("unlock"));
    assert_eq!(newest.attempt_id.as_deref(), Some("attempt-2"));

    let json = serde_json::to_value(newest).expect("serialize log");
    assert_eq!(json["createdAt"], "2026-11-15T12:00:00.000Z");
    assert_eq!(json["studentName"], "Siti");
    assert_eq!(json["violationType"], "Kode buka");
    assert_eq!(json["totalViolations"], 0);
    assert_eq!(json["attemptId"], "attempt-2");
    // The internal `reason` column is exposed only as violationType.
    assert!(json.get("reason").is_none());
}

#[tokio::test]
async fn legacy_logs_without_attempt_or_kind_are_preserved_as_null() {
    let (_dir, _path, store) = fixture().await;
    store
        .execute(
            "INSERT INTO logs (\
                 id, reason, total_violations, student_name, nisn, subject, \
                 \"timestamp\", created_at\
             ) VALUES (\
                 'log-legacy', 'Pindah tab', 3, 'Budi', '0099999999', \
                 'Informatika', '15/11/2026, 08.00.00', \
                 '2026-11-15T08:00:00.000Z'\
             )",
            &[],
        )
        .await
        .expect("seed a legacy audit row without identifiers");

    let repository = AuditRepository::new(store);
    let page = repository.list_page(None).await.expect("list logs");
    assert_eq!(page.logs.len(), 1);
    let log = &page.logs[0];
    assert_eq!(log.kind, None);
    assert_eq!(log.attempt_id, None);
    assert_eq!(log.violation_type, "Pindah tab");
    assert_eq!(log.student_name, "Budi");
    assert_eq!(log.total_violations, 3);

    let json = serde_json::to_value(log).expect("serialize legacy log");
    assert!(json["kind"].is_null());
    assert!(json["attemptId"].is_null());
    assert_eq!(json["violationType"], "Pindah tab");
}

#[tokio::test]
async fn audit_listing_applies_the_clamped_limit() {
    let (_dir, _path, store) = fixture().await;
    for index in 0..5 {
        insert_log(
            &store,
            &format!("log-{index}"),
            &format!("2026-11-15T1{index}:00:00.000Z"),
            "violation",
            "Pindah tab",
            index,
            &format!("attempt-{index}"),
            "Budi",
        )
        .await;
    }
    let repository = AuditRepository::new(store);

    let page = repository.list_page(Some("2")).await.expect("limited list");
    assert_eq!(page.limit, 2);
    assert_eq!(page.logs.len(), 2);
    assert_eq!(page.logs[0].id, "log-4");
    assert_eq!(page.logs[1].id, "log-3");

    let clamped = repository.list_page(Some("0")).await.expect("clamped list");
    assert_eq!(clamped.limit, 1);
    assert_eq!(clamped.logs.len(), 1);

    let fallback = repository
        .list_page(Some("not-a-number"))
        .await
        .expect("fallback list");
    assert_eq!(fallback.limit, 200);
    assert_eq!(fallback.logs.len(), 5);
}

#[tokio::test]
async fn violations_page_truncates_at_five_hundred_rows() {
    let (_dir, _path, store) = fixture().await;
    for index in 0..500 {
        insert_log(
            &store,
            &format!("log-{index:03}"),
            &format!("2026-11-15T10:00:{:02}.000Z", index % 60),
            "violation",
            "Pindah tab",
            1,
            &format!("attempt-{index}"),
            "Budi",
        )
        .await;
    }
    let repository = AuditRepository::new(store);
    let page = repository.violations_page().await.expect("violations page");
    assert_eq!(page.log_limit, 500);
    assert_eq!(page.logs.len(), 500);
    assert!(page.truncated, "500 rows must mark the page truncated");

    let json = serde_json::to_value(&page).expect("serialize page");
    assert_eq!(json["logLimit"], 500);
    assert_eq!(json["truncated"], true);
    assert_eq!(json["logs"].as_array().map(Vec::len), Some(500));

    let short = repository
        .violations_page_with_limit(2)
        .await
        .expect("short page");
    assert_eq!(short.logs.len(), 2);
    assert!(short.truncated);
}

#[tokio::test]
async fn audit_service_enforces_teacher_guard_and_parses_limit() {
    let (_dir, _path, store) = fixture().await;
    insert_log(
        &store,
        "log-1",
        "2026-11-15T10:00:00.000Z",
        "violation",
        "Pindah tab",
        1,
        "attempt-1",
        "Budi",
    )
    .await;
    let service = AuditService::new(AuditRepository::new(store));
    let teacher = teacher_user();
    let admin = superadmin_user();

    assert_eq!(
        service.list_logs(None, None).await.expect_err("anonymous"),
        AuditError::TeacherRequired
    );
    assert_eq!(
        service
            .list_logs(None, None)
            .await
            .expect_err("anonymous")
            .message(),
        TEACHER_DENIED_MESSAGE
    );

    let page = service
        .list_logs(Some(&teacher), Some("1"))
        .await
        .expect("teacher logs");
    assert_eq!(page.limit, 1);
    assert_eq!(page.logs.len(), 1);

    service
        .list_logs(Some(&admin), None)
        .await
        .expect("superadmin may read logs");
}

#[tokio::test]
async fn audit_service_limits_room_scoped_teachers_to_their_own_logs() {
    let (_dir, _path, store) = fixture().await;
    insert_attempt(&store, "attempt-room-7", "07").await;
    insert_attempt(&store, "attempt-room-8", "8").await;
    insert_log(
        &store,
        "log-room-7",
        "2026-11-15T10:00:00.000Z",
        "violation",
        "Pindah tab",
        1,
        "attempt-room-7",
        "Budi",
    )
    .await;
    insert_log(
        &store,
        "log-room-8",
        "2026-11-15T11:00:00.000Z",
        "violation",
        "Pindah tab",
        1,
        "attempt-room-8",
        "Siti",
    )
    .await;

    let service = AuditService::new(AuditRepository::new(store));
    let teacher = teacher_in_room("7");

    let logs = service
        .list_logs(Some(&teacher), None)
        .await
        .expect("scoped logs");
    assert_eq!(logs.logs.len(), 1);
    assert_eq!(logs.logs[0].id, "log-room-7");

    let violations = service
        .violations(Some(&teacher))
        .await
        .expect("scoped violations");
    assert_eq!(violations.logs.len(), 1);
    assert_eq!(violations.logs[0].id, "log-room-7");

    // An unrestricted teacher still sees both rooms.
    let all = service
        .violations(Some(&teacher_user()))
        .await
        .expect("all violations");
    assert_eq!(all.logs.len(), 2);
}

#[tokio::test]
async fn audit_subject_values_are_parameterized_and_preserved() {
    let (_dir, _path, store) = fixture().await;
    let repository = AuditRepository::new(store.clone());
    insert_log(
        &store,
        "log-quote",
        "2026-11-15T10:00:00.000Z",
        "violation",
        "Nilai 'kutip' & -- komentar",
        1,
        "attempt'); DROP TABLE logs; --",
        "Nama 'Siswa'",
    )
    .await;

    let page = repository.list_page(Some("10")).await.expect("list logs");
    assert_eq!(page.logs.len(), 1);
    assert_eq!(
        page.logs[0].attempt_id.as_deref(),
        Some("attempt'); DROP TABLE logs; --")
    );
    assert_eq!(page.logs[0].student_name, "Nama 'Siswa'");
    assert_eq!(page.logs[0].violation_type, "Nilai 'kutip' & -- komentar");

    // The table still exists and remains queryable after the injection-shaped
    // values were bound as parameters.
    let again: AuditLogPage = repository.list_page(None).await.expect("still queryable");
    assert_eq!(again.logs.len(), 1);
}

#[tokio::test]
async fn audit_rows_remain_append_only() {
    let (_dir, _path, store) = fixture().await;
    insert_log(
        &store,
        "log-1",
        "2026-11-15T10:00:00.000Z",
        "violation",
        "Pindah tab",
        1,
        "attempt-1",
        "Budi",
    )
    .await;

    let update = store
        .execute(
            "UPDATE logs SET reason = 'changed' WHERE id = ?1",
            &[SqlValue::Text("log-1".to_owned())],
        )
        .await;
    assert!(update.is_err(), "the schema must reject audit updates");

    let delete = store
        .execute(
            "DELETE FROM logs WHERE id = ?1",
            &[SqlValue::Text("log-1".to_owned())],
        )
        .await;
    assert!(delete.is_err(), "the schema must reject audit deletes");
}

// ---------------------------------------------------------------------------
// Error contract
// ---------------------------------------------------------------------------

#[test]
fn errors_expose_exact_status_and_messages() {
    assert_eq!(SettingsError::InvalidWebhookUrl.status(), 400);
    assert_eq!(
        SettingsError::InvalidWebhookUrl.message(),
        INVALID_WEBHOOK_MESSAGE
    );
    assert_eq!(SettingsError::InvalidGoogleFormUrl.status(), 400);
    assert_eq!(
        SettingsError::InvalidGoogleFormUrl.message(),
        INVALID_FORM_MESSAGE
    );
    assert_eq!(SettingsError::TeacherRequired.status(), 401);
    assert_eq!(
        SettingsError::TeacherRequired.message(),
        TEACHER_DENIED_MESSAGE
    );
    assert_eq!(SettingsError::SuperadminRequired.status(), 403);
    assert_eq!(
        SettingsError::SuperadminRequired.message(),
        SUPERADMIN_DENIED_MESSAGE
    );
    assert_eq!(SettingsError::Storage.status(), 500);

    assert_eq!(AuditError::TeacherRequired.status(), 401);
    assert_eq!(
        AuditError::TeacherRequired.message(),
        TEACHER_DENIED_MESSAGE
    );
    assert_eq!(AuditError::Storage.status(), 500);
}
