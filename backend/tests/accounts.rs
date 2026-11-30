//! Task C2 account repository contract tests.
//!
//! These tests exercise the SQL-backed account repository against an isolated
//! local libSQL file database. They never read `.env`, connect to Turso, or
//! touch a deployed service.
//!
//! The production modules are imported from the public `examshield_backend`
//! crate, so these tests run against exactly the code the service ships.
//!
//! Coverage:
//! - normalized, unique usernames;
//! - create/update/disable/delete including public password-free projections;
//! - session_version invalidation and disabled/deleted account resolution;
//! - self-protection and final-active-superadmin invariants;
//! - two independent database connections racing disable/delete/duplicate
//!   create so at least one active superadmin always remains.

#![cfg(feature = "test-local")]
#![allow(dead_code, unused_imports)]

use examshield_backend::{accounts, auth, config, storage};

use accounts::{AccountError, AccountPatch, AccountRepository, NewAccount, PasswordUpgradeOutcome};
use auth::{AccountDirectory, AccountRecord, Role};
use config::SecretString;
use std::path::PathBuf;
use storage::{run_embedded_migrations, SqlValue, Store};
use tempfile::TempDir;

const PASSWORD: &str = "rahasia-uji-123";
const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";

fn database_path(dir: &TempDir, name: &str) -> PathBuf {
    dir.path().join(name)
}

async fn open_migrated(dir: &TempDir) -> Store {
    let store = Store::open_local(database_path(dir, "accounts.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    store
}

async fn repository() -> (TempDir, AccountRepository) {
    let dir = TempDir::new().expect("temp dir");
    let store = open_migrated(&dir).await;
    (dir, AccountRepository::new(store))
}

fn teacher(username: &str) -> NewAccount {
    NewAccount::teacher(username, PASSWORD)
}

fn superadmin(username: &str) -> NewAccount {
    NewAccount::with_role(username, PASSWORD, Role::Superadmin)
}

fn active(value: bool) -> AccountPatch {
    AccountPatch {
        active: Some(value),
        ..AccountPatch::default()
    }
}

fn signer() -> auth::session::SessionSigner {
    auth::session::SessionSigner::new(SecretString::new(SESSION_SECRET))
        .expect("strong test secret")
}

/// A snapshot directory lets a test resolve an already-issued session token
/// against the account state fetched from the real repository.
struct SnapshotDirectory(Option<AccountRecord>);

impl AccountDirectory for SnapshotDirectory {
    type Error = &'static str;

    fn find_by_username(&self, username: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Ok(self
            .0
            .clone()
            .filter(|account| account.username == username))
    }

    fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Ok(self.0.clone().filter(|account| account.id == id))
    }
}

async fn record(repo: &AccountRepository, id: &str) -> AccountRecord {
    repo.find_account_by_id(id)
        .await
        .expect("account lookup")
        .expect("account exists")
}

async fn count_active_superadmins(repo: &AccountRepository) -> usize {
    repo.list()
        .await
        .expect("list accounts")
        .into_iter()
        .filter(|account| account.active && account.role == Role::Superadmin)
        .count()
}

// ---------------------------------------------------------------------------
// Username normalization and uniqueness
// ---------------------------------------------------------------------------

#[tokio::test]
async fn usernames_are_trimmed_and_lowercased_for_storage_and_lookup() {
    let (_dir, repo) = repository().await;

    let account = repo
        .create(teacher("  Teacher.One  "))
        .await
        .expect("create normalized account");

    assert_eq!(account.username, "teacher.one");
    assert_eq!(account.role, Role::Teacher);
    assert!(account.active);

    let found = repo
        .find_account_by_username("  TEACHER.ONE ")
        .await
        .expect("lookup")
        .expect("account found by normalized username");
    assert_eq!(found.id, account.id);

    // The database itself stores only the normalized form.
    let row = repo
        .store()
        .query_one(
            "SELECT username FROM accounts WHERE id = ?1",
            &[SqlValue::Text(account.id.clone())],
        )
        .await
        .expect("raw lookup")
        .expect("row");
    assert_eq!(row.text("username"), Some("teacher.one"));
}

#[tokio::test]
async fn duplicate_usernames_are_rejected_case_insensitively() {
    let (_dir, repo) = repository().await;

    repo.create(teacher("duplicate.user"))
        .await
        .expect("first create");

    let error = repo
        .create(teacher("  DUPLICATE.USER "))
        .await
        .expect_err("second create must fail");
    assert_eq!(error, AccountError::UsernameTaken);
    assert_eq!(error.status(), 409);
    assert_eq!(error.code(), "username-taken");
    assert_eq!(repo.list().await.expect("list").len(), 1);
}

#[tokio::test]
async fn username_and_password_policy_matches_the_legacy_contract() {
    let (_dir, repo) = repository().await;

    for invalid in [
        "ab",            // too short
        "-leading",      // must start alphanumeric
        "has space",     // disallowed character
        "huruf/garis",   // disallowed character
        &"x".repeat(33), // too long
    ] {
        assert_eq!(
            repo.create(teacher(invalid))
                .await
                .expect_err("invalid username"),
            AccountError::InvalidUsername,
            "username {invalid:?} should be rejected"
        );
    }

    let exactly_32 = "a".repeat(32);
    assert_eq!(
        repo.create(teacher(&exactly_32))
            .await
            .expect("32-character username accepted")
            .username,
        exactly_32
    );

    assert_eq!(
        repo.create(NewAccount::teacher("short.pass", "1234567"))
            .await
            .expect_err("short password"),
        AccountError::PasswordTooShort
    );
    let long_password = "x".repeat(201);
    assert_eq!(
        repo.create(NewAccount::teacher("long.pass", &long_password))
            .await
            .expect_err("long password"),
        AccountError::PasswordTooLong
    );
}

// ---------------------------------------------------------------------------
// Create and public projection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_stores_only_an_argon2id_hash_and_returns_no_secret_fields() {
    let (_dir, repo) = repository().await;

    let account = repo.create(teacher("guru.contract")).await.expect("create");

    assert!(!account.id.is_empty());
    assert_eq!(account.username, "guru.contract");
    assert!(account.created_at.ends_with('Z'));
    assert_eq!(account.created_at.len(), 24, "millisecond UTC timestamp");

    let stored = record(&repo, &account.id).await;
    assert!(stored.password_hash.starts_with("$argon2id$"));
    assert!(!stored.password_hash.contains(PASSWORD));
    assert!(auth::password::verify_password(
        &stored.password_hash,
        PASSWORD
    ));
    assert_eq!(stored.session_version, 0);
    assert!(stored.active);

    let json = serde_json::to_value(&account).expect("serialize public account");
    let object = json.as_object().expect("account object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "active",
            "assignedRoom",
            "createdAt",
            "id",
            "role",
            "updatedAt",
            "username"
        ]
    );
    assert!(!json.to_string().contains("password"));
    assert!(!json.to_string().contains("sessionVersion"));
}

#[tokio::test]
async fn create_defaults_to_an_active_teacher_and_honors_superadmin_role() {
    let (_dir, repo) = repository().await;

    let teacher = repo.create(teacher("default.role")).await.expect("create");
    assert_eq!(teacher.role, Role::Teacher);
    assert!(teacher.active);

    let admin = repo
        .create(superadmin("admin.role"))
        .await
        .expect("create superadmin");
    assert_eq!(admin.role, Role::Superadmin);

    let inactive = repo
        .create(NewAccount {
            username: "inactive.role".to_owned(),
            password: PASSWORD.to_owned(),
            role: Role::Teacher,
            assigned_room: String::new(),
            active: false,
        })
        .await
        .expect("create inactive");
    assert!(!inactive.active);
}

// ---------------------------------------------------------------------------
// Update, disable and session invalidation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn update_normalizes_usernames_and_rejects_duplicates() {
    let (_dir, repo) = repository().await;
    let first = repo.create(teacher("first.user")).await.expect("first");
    let second = repo.create(teacher("second.user")).await.expect("second");

    let updated = repo
        .update(
            &first.id,
            AccountPatch {
                username: Some("  Renamed.User ".to_owned()),
                ..AccountPatch::default()
            },
            &second.id,
        )
        .await
        .expect("rename");
    assert_eq!(updated.username, "renamed.user");
    assert_eq!(
        repo.find_account_by_username("RENAMED.USER")
            .await
            .expect("lookup")
            .expect("renamed account")
            .id,
        first.id
    );

    let error = repo
        .update(
            &first.id,
            AccountPatch {
                username: Some("SECOND.USER".to_owned()),
                ..AccountPatch::default()
            },
            &second.id,
        )
        .await
        .expect_err("duplicate rename");
    assert_eq!(error, AccountError::UsernameTaken);
}

#[tokio::test]
async fn password_change_bumps_session_version_and_rotates_the_hash() {
    let (_dir, repo) = repository().await;
    let account = repo.create(teacher("rotate.pass")).await.expect("create");
    let before = record(&repo, &account.id).await;
    assert_eq!(before.session_version, 0);

    let updated = repo
        .update(
            &account.id,
            AccountPatch {
                password: Some("password-baru-456".to_owned()),
                ..AccountPatch::default()
            },
            &account.id,
        )
        .await
        .expect("change password");

    let after = record(&repo, &account.id).await;
    assert_eq!(after.session_version, 1);
    assert_ne!(before.password_hash, after.password_hash);
    assert!(auth::password::verify_password(
        &after.password_hash,
        "password-baru-456"
    ));
    assert!(!auth::password::verify_password(
        &after.password_hash,
        PASSWORD
    ));
    assert!(!updated.updated_at.is_empty());

    // The stored hash is never part of the public account value.
    let json = serde_json::to_string(&updated).expect("serialize");
    assert!(!json.contains(&after.password_hash));
}

#[tokio::test]
async fn issued_session_stops_resolving_after_password_change_and_disable() {
    let (_dir, repo) = repository().await;
    let account = repo.create(teacher("session.user")).await.expect("create");
    let before = record(&repo, &account.id).await;
    let now = 1_760_000_000_000i64;
    let token = signer().sign(&before, now).expect("sign session");

    let live = SnapshotDirectory(Some(record(&repo, &account.id).await));
    assert!(
        signer()
            .resolve_session(&token, now + 1_000, &live)
            .expect("resolve")
            .is_some(),
        "fresh session resolves"
    );

    repo.update(
        &account.id,
        AccountPatch {
            password: Some("password-baru-456".to_owned()),
            ..AccountPatch::default()
        },
        &account.id,
    )
    .await
    .expect("change password");

    let after_password = SnapshotDirectory(Some(record(&repo, &account.id).await));
    assert!(
        signer()
            .resolve_session(&token, now + 2_000, &after_password)
            .expect("resolve")
            .is_none(),
        "password change revokes the old session"
    );

    // A fresh token resolves again, then disabling revokes it.
    let current = record(&repo, &account.id).await;
    let fresh_token = signer().sign(&current, now + 3_000).expect("sign");
    let enabled = SnapshotDirectory(Some(current));
    assert!(signer()
        .resolve_session(&fresh_token, now + 4_000, &enabled)
        .expect("resolve")
        .is_some());

    repo.update(&account.id, active(false), "another-actor")
        .await
        .expect("disable");
    let disabled = SnapshotDirectory(Some(record(&repo, &account.id).await));
    assert!(signer()
        .resolve_session(&fresh_token, now + 5_000, &disabled)
        .expect("resolve")
        .is_none());

    // Re-enabling must not resurrect a token issued before the disable.
    repo.update(&account.id, active(true), "another-actor")
        .await
        .expect("re-enable");
    let reenabled = SnapshotDirectory(Some(record(&repo, &account.id).await));
    assert!(signer()
        .resolve_session(&fresh_token, now + 6_000, &reenabled)
        .expect("resolve")
        .is_none());
}

#[tokio::test]
async fn disable_and_role_change_are_visible_publicly_and_bump_session_version() {
    let (_dir, repo) = repository().await;
    let actor = repo
        .create(superadmin("mutable.actor"))
        .await
        .expect("actor");
    let account = repo.create(teacher("mutable.user")).await.expect("create");

    let promoted = repo
        .update(
            &account.id,
            AccountPatch {
                role: Some(Role::Superadmin),
                ..AccountPatch::default()
            },
            &actor.id,
        )
        .await
        .expect("promote");
    assert_eq!(promoted.role, Role::Superadmin);
    assert_eq!(record(&repo, &account.id).await.session_version, 1);

    let disabled = repo
        .update(&account.id, active(false), &actor.id)
        .await
        .expect("disable");
    assert!(!disabled.active);
    assert_eq!(record(&repo, &account.id).await.session_version, 2);
}

#[tokio::test]
async fn updating_a_missing_account_returns_not_found() {
    let (_dir, repo) = repository().await;
    let error = repo
        .update("missing-id", active(false), "actor")
        .await
        .expect_err("missing account");
    assert_eq!(error, AccountError::NotFound);
    assert_eq!(error.status(), 404);
    assert_eq!(error.code(), "account-not-found");
}

// ---------------------------------------------------------------------------
// Delete and session invalidation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn deleting_an_account_removes_the_row_and_invalidates_its_session() {
    let (_dir, repo) = repository().await;
    let actor = repo
        .create(superadmin("delete.actor"))
        .await
        .expect("actor");
    let target = repo.create(teacher("delete.target")).await.expect("target");

    let current = record(&repo, &target.id).await;
    let token = signer()
        .sign(&current, 1_760_000_000_000)
        .expect("sign session");

    repo.delete(&target.id, &actor.id).await.expect("delete");
    assert!(repo
        .find_account_by_id(&target.id)
        .await
        .expect("lookup")
        .is_none());

    let gone = SnapshotDirectory(None);
    assert!(signer()
        .resolve_session(&token, 1_760_000_001_000, &gone)
        .expect("resolve")
        .is_none());
    assert_eq!(repo.list().await.expect("list").len(), 1);
}

#[tokio::test]
async fn deleting_a_missing_account_returns_not_found() {
    let (_dir, repo) = repository().await;
    let error = repo
        .delete("missing-id", "actor")
        .await
        .expect_err("missing account");
    assert_eq!(error, AccountError::NotFound);
}

// ---------------------------------------------------------------------------
// Self-protection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_account_cannot_demote_disable_or_delete_itself() {
    let (_dir, repo) = repository().await;
    let admin = repo.create(superadmin("self.admin")).await.expect("create");

    let demote = repo
        .update(
            &admin.id,
            AccountPatch {
                role: Some(Role::Teacher),
                ..AccountPatch::default()
            },
            &admin.id,
        )
        .await
        .expect_err("self demotion");
    assert_eq!(demote, AccountError::SelfProtected);
    assert_eq!(demote.status(), 403);
    assert_eq!(demote.code(), "self-protected");

    let disable = repo
        .update(&admin.id, active(false), &admin.id)
        .await
        .expect_err("self disable");
    assert_eq!(disable, AccountError::SelfProtected);

    let delete = repo
        .delete(&admin.id, &admin.id)
        .await
        .expect_err("self delete");
    assert_eq!(delete, AccountError::SelfDelete);
    assert_eq!(delete.status(), 403);
    assert_eq!(delete.code(), "self-protected");

    let unchanged = record(&repo, &admin.id).await;
    assert!(unchanged.active);
    assert_eq!(unchanged.role, Role::Superadmin);
}

// ---------------------------------------------------------------------------
// Final active superadmin invariant
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_final_active_superadmin_cannot_be_demoted_disabled_or_deleted() {
    let (_dir, repo) = repository().await;
    let admin = repo.create(superadmin("only.admin")).await.expect("create");

    let demote = repo
        .update(
            &admin.id,
            AccountPatch {
                role: Some(Role::Teacher),
                ..AccountPatch::default()
            },
            "another-actor",
        )
        .await
        .expect_err("demote final superadmin");
    assert_eq!(demote, AccountError::LastSuperadmin);
    assert_eq!(demote.status(), 409);
    assert_eq!(demote.code(), "last-superadmin");

    let disable = repo
        .update(&admin.id, active(false), "another-actor")
        .await
        .expect_err("disable final superadmin");
    assert_eq!(disable, AccountError::LastSuperadmin);

    let delete = repo
        .delete(&admin.id, "another-actor")
        .await
        .expect_err("delete final superadmin");
    assert_eq!(delete, AccountError::LastSuperadminDelete);

    let unchanged = record(&repo, &admin.id).await;
    assert!(unchanged.active);
    assert_eq!(unchanged.role, Role::Superadmin);
}

#[tokio::test]
async fn removing_one_of_two_active_superadmins_is_allowed() {
    let (_dir, repo) = repository().await;
    let first = repo.create(superadmin("first.admin")).await.expect("first");
    let second = repo
        .create(superadmin("second.admin"))
        .await
        .expect("second");
    assert_eq!(count_active_superadmins(&repo).await, 2);

    repo.delete(&first.id, &second.id)
        .await
        .expect("one of two may be removed");
    assert_eq!(count_active_superadmins(&repo).await, 1);

    // Once only one remains, it is protected even from a different actor id.
    let error = repo
        .delete(&second.id, "another-actor")
        .await
        .expect_err("final superadmin");
    assert_eq!(error, AccountError::LastSuperadminDelete);
}

// ---------------------------------------------------------------------------
// Two independent database connections
// ---------------------------------------------------------------------------

async fn race_repository(dir: &TempDir) -> (Store, AccountRepository, AccountRepository) {
    let path = database_path(dir, "race.db");
    let first = Store::open_local(&path).await.expect("open first");
    run_embedded_migrations(&first)
        .await
        .expect("apply migrations");
    let second = Store::open_local(&path).await.expect("open second");
    (
        first.clone(),
        AccountRepository::new(first),
        AccountRepository::new(second),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_disable_of_two_superadmins_leaves_exactly_one_active() {
    let dir = TempDir::new().expect("temp dir");
    let (_store, first, second) = race_repository(&dir).await;

    let alpha = first.create(superadmin("race.alpha")).await.expect("alpha");
    let beta = first.create(superadmin("race.beta")).await.expect("beta");
    assert_eq!(count_active_superadmins(&first).await, 2);

    let disable_beta = first.update(&beta.id, active(false), &alpha.id);
    let disable_alpha = second.update(&alpha.id, active(false), &beta.id);
    let (left, right) = tokio::join!(disable_beta, disable_alpha);

    let successes = usize::from(left.is_ok()) + usize::from(right.is_ok());
    let errors: Vec<AccountError> = [left, right].into_iter().filter_map(Result::err).collect();
    assert_eq!(successes, 1, "exactly one concurrent disable may win");
    assert_eq!(errors, vec![AccountError::LastSuperadmin]);
    assert_eq!(count_active_superadmins(&first).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_delete_of_two_superadmins_leaves_exactly_one_account() {
    let dir = TempDir::new().expect("temp dir");
    let (_store, first, second) = race_repository(&dir).await;

    let alpha = first
        .create(superadmin("race.delete.alpha"))
        .await
        .expect("alpha");
    let beta = first
        .create(superadmin("race.delete.beta"))
        .await
        .expect("beta");

    let delete_beta = first.delete(&beta.id, &alpha.id);
    let delete_alpha = second.delete(&alpha.id, &beta.id);
    let (left, right) = tokio::join!(delete_beta, delete_alpha);

    let successes = usize::from(left.is_ok()) + usize::from(right.is_ok());
    let errors: Vec<AccountError> = [left, right].into_iter().filter_map(Result::err).collect();
    assert_eq!(successes, 1, "exactly one concurrent delete may win");
    assert_eq!(errors, vec![AccountError::LastSuperadminDelete]);
    assert_eq!(first.list().await.expect("list").len(), 1);
    assert_eq!(count_active_superadmins(&first).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_create_of_the_same_username_accepts_exactly_one() {
    let dir = TempDir::new().expect("temp dir");
    let (_store, first, second) = race_repository(&dir).await;

    let create_first = first.create(teacher("race.same.user"));
    let create_second = second.create(teacher("RACE.SAME.USER"));
    let (left, right) = tokio::join!(create_first, create_second);

    let successes = usize::from(left.is_ok()) + usize::from(right.is_ok());
    let errors: Vec<AccountError> = [left, right].into_iter().filter_map(Result::err).collect();
    assert_eq!(successes, 1, "exactly one concurrent create may win");
    assert_eq!(errors, vec![AccountError::UsernameTaken]);
    assert_eq!(first.list().await.expect("list").len(), 1);
}

fn _assert_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AccountRepository>();
}

// ---------------------------------------------------------------------------
// Conditional password-hash upgrade
// ---------------------------------------------------------------------------

#[tokio::test]
async fn conditional_password_upgrade_applies_only_to_the_exact_stored_state() {
    let (_dir, repo) = repository().await;
    let created = repo
        .create(teacher("upgrade.teacher"))
        .await
        .expect("create teacher");
    let original = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    let replacement = auth::password::hash_password(PASSWORD).expect("replacement hash");
    let second_replacement = auth::password::hash_password(PASSWORD).expect("second replacement");

    assert_eq!(
        repo.upgrade_password_hash_if_current(
            &created.id,
            &original.password_hash,
            original.session_version,
            &replacement,
        )
        .await
        .expect("conditional upgrade"),
        PasswordUpgradeOutcome::Applied
    );

    let upgraded = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    assert_eq!(upgraded.password_hash, replacement);
    assert_eq!(
        upgraded.session_version, original.session_version,
        "a parameter-only rehash is not a credential change"
    );
    assert!(auth::password::verify_password(
        &upgraded.password_hash,
        PASSWORD
    ));

    // A second request that still carries the pre-upgrade value must lose.
    assert_eq!(
        repo.upgrade_password_hash_if_current(
            &created.id,
            &original.password_hash,
            original.session_version,
            &second_replacement,
        )
        .await
        .expect("conditional upgrade"),
        PasswordUpgradeOutcome::SecurityStateChanged
    );
    let unchanged = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    assert_eq!(unchanged.password_hash, replacement);
}

#[tokio::test]
async fn conditional_upgrade_loses_to_a_concurrent_password_reset() {
    let (_dir, repo) = repository().await;
    let created = repo
        .create(teacher("upgrade.reset"))
        .await
        .expect("create teacher");
    let original = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");

    repo.update(
        &created.id,
        AccountPatch {
            password: Some("ResetPassword!24".to_owned()),
            ..AccountPatch::default()
        },
        &created.id,
    )
    .await
    .expect("concurrent password reset");
    let reset = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    assert_ne!(reset.password_hash, original.password_hash);
    assert!(reset.session_version > original.session_version);

    let replacement = auth::password::hash_password(PASSWORD).expect("replacement hash");
    assert_eq!(
        repo.upgrade_password_hash_if_current(
            &created.id,
            &original.password_hash,
            original.session_version,
            &replacement,
        )
        .await
        .expect("conditional upgrade"),
        PasswordUpgradeOutcome::SecurityStateChanged
    );

    let after = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    assert_eq!(
        after.password_hash, reset.password_hash,
        "a failed upgrade must never overwrite the reset hash"
    );
    assert_eq!(after.session_version, reset.session_version);
    assert!(auth::password::verify_password(
        &after.password_hash,
        "ResetPassword!24"
    ));
}

#[tokio::test]
async fn conditional_upgrade_rejects_inactive_and_missing_accounts() {
    let (_dir, repo) = repository().await;
    let admin = repo
        .create(superadmin("upgrade.admin"))
        .await
        .expect("create admin");
    let created = repo
        .create(teacher("upgrade.disabled"))
        .await
        .expect("create teacher");
    repo.update(&created.id, active(false), &admin.id)
        .await
        .expect("disable teacher");

    let disabled = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    assert!(!disabled.active);
    let replacement = auth::password::hash_password(PASSWORD).expect("replacement hash");

    assert_eq!(
        repo.upgrade_password_hash_if_current(
            &created.id,
            &disabled.password_hash,
            disabled.session_version,
            &replacement,
        )
        .await
        .expect("conditional upgrade"),
        PasswordUpgradeOutcome::SecurityStateChanged
    );
    let after = repo
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    assert_eq!(after.password_hash, disabled.password_hash);
    assert_eq!(after.session_version, disabled.session_version);

    assert_eq!(
        repo.upgrade_password_hash_if_current(
            "missing-account",
            &disabled.password_hash,
            disabled.session_version,
            &replacement,
        )
        .await
        .expect("conditional upgrade"),
        PasswordUpgradeOutcome::SecurityStateChanged
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_conditional_upgrades_apply_exactly_once() {
    let dir = TempDir::new().expect("temp dir");
    let (_store, first, second) = race_repository(&dir).await;
    let created = first
        .create(teacher("upgrade.race"))
        .await
        .expect("create teacher");
    let original = first
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    let first_hash = auth::password::hash_password(PASSWORD).expect("first hash");
    let second_hash = auth::password::hash_password(PASSWORD).expect("second hash");

    let left = first.upgrade_password_hash_if_current(
        &created.id,
        &original.password_hash,
        original.session_version,
        &first_hash,
    );
    let right = second.upgrade_password_hash_if_current(
        &created.id,
        &original.password_hash,
        original.session_version,
        &second_hash,
    );
    let (left, right) = tokio::join!(left, right);
    let outcomes = [
        left.expect("first conditional upgrade"),
        right.expect("second conditional upgrade"),
    ];

    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| **outcome == PasswordUpgradeOutcome::Applied)
            .count(),
        1,
        "exactly one conditional upgrade may win"
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| **outcome == PasswordUpgradeOutcome::SecurityStateChanged)
            .count(),
        1
    );

    let final_record = first
        .find_account_by_id(&created.id)
        .await
        .expect("lookup")
        .expect("account");
    assert!(
        final_record.password_hash == first_hash || final_record.password_hash == second_hash,
        "the winning replacement hash must be persisted"
    );
    assert!(!auth::password::password_needs_rehash(
        &final_record.password_hash
    ));
    assert_eq!(final_record.session_version, original.session_version);
}
