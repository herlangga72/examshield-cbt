// Contract tests for the authentication core (Task C1).
//
// These tests exercise only the dependency-injected core: password hashing
// and verification, dummy-hash behavior, signed sessions, cookie attributes,
// same-origin CSRF validation, role guards, and the login rate limiter.
//
// Account persistence is intentionally out of scope. Tests use an in-memory
// `AccountDirectory` fake. HTTP handler wiring is the coordinator's job.

use std::{cell::RefCell, collections::HashMap, sync::OnceLock, time::Duration};

use examshield_backend::{
    auth::{
        cookie, csrf::CsrfPolicy, guards, password, rate_limit, session, session::SessionSigner,
        AccountDirectory, AccountRecord, AuthError, Role, SessionUser, COOKIE_NAME,
        LEGACY_COOKIE_NAME, SESSION_MAX_AGE_SECONDS,
    },
    config::SecretString,
};

const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";

fn test_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| {
        password::hash_password("ContractGuru!23").expect("hash should be produced")
    })
}

fn account(
    id: &str,
    username: &str,
    role: Role,
    active: bool,
    session_version: i64,
) -> AccountRecord {
    AccountRecord {
        id: id.to_owned(),
        username: username.to_owned(),
        role,
        assigned_room: String::new(),
        active,
        session_version,
        password_hash: test_hash().to_owned(),
    }
}

#[derive(Default)]
struct FakeDirectory {
    by_id: HashMap<String, AccountRecord>,
    by_username: HashMap<String, AccountRecord>,
    lookups: RefCell<Vec<String>>,
    fail: bool,
}

impl FakeDirectory {
    fn with_account(account: AccountRecord) -> Self {
        let mut directory = Self::default();
        directory.insert(account);
        directory
    }

    fn insert(&mut self, account: AccountRecord) {
        self.by_id.insert(account.id.clone(), account.clone());
        self.by_username.insert(account.username.clone(), account);
    }

    fn lookups(&self) -> Vec<String> {
        self.lookups.borrow().clone()
    }
}

impl AccountDirectory for FakeDirectory {
    type Error = &'static str;

    fn find_by_username(&self, username: &str) -> Result<Option<AccountRecord>, Self::Error> {
        self.lookups
            .borrow_mut()
            .push(format!("username:{username}"));
        if self.fail {
            return Err("directory unavailable");
        }
        Ok(self.by_username.get(username).cloned())
    }

    fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, Self::Error> {
        self.lookups.borrow_mut().push(format!("id:{id}"));
        if self.fail {
            return Err("directory unavailable");
        }
        Ok(self.by_id.get(id).cloned())
    }
}

fn signer() -> SessionSigner {
    SessionSigner::new(SecretString::new(SESSION_SECRET)).expect("strong test secret")
}

// ---------------------------------------------------------------------------
// Password hashing and verification
// ---------------------------------------------------------------------------

#[test]
fn hash_password_produces_an_argon2id_hash_that_verifies() {
    let hash = password::hash_password("rahasia-uji-123").expect("hash");
    assert!(hash.starts_with("$argon2id$"), "unexpected hash: {hash}");
    assert!(password::verify_password(&hash, "rahasia-uji-123"));
    assert!(!password::verify_password(&hash, "password-salah"));
}

#[test]
fn password_hashes_use_fresh_salts() {
    let first = password::hash_password("same-password").expect("hash one");
    let second = password::hash_password("same-password").expect("hash two");
    assert_ne!(first, second);
    assert!(password::verify_password(&first, "same-password"));
    assert!(password::verify_password(&second, "same-password"));
}

#[test]
fn verify_password_rejects_a_malformed_hash_without_panicking() {
    assert!(!password::verify_password("bukan-hash-argon2", "apa-saja"));
    assert!(!password::verify_password("", "apa-saja"));
    assert!(!password::verify_password("$argon2id$broken", "apa-saja"));
}

#[test]
fn dummy_hash_is_a_valid_argon2id_hash() {
    assert!(password::DUMMY_PASSWORD_HASH.starts_with("$argon2id$"));
    // A malformed constant would make verification bail out before doing work.
    assert!(!password::verify_password(
        password::DUMMY_PASSWORD_HASH,
        "definitely-not-the-dummy-password"
    ));
}

#[test]
fn verify_login_returns_the_user_for_a_valid_active_account() {
    let directory =
        FakeDirectory::with_account(account("acct-1", "contract-guru", Role::Teacher, true, 0));

    let result =
        password::verify_login(&directory, "  Contract-Guru  ", "ContractGuru!23").expect("lookup");

    assert_eq!(
        result.user,
        Some(SessionUser {
            id: "acct-1".to_owned(),
            username: "contract-guru".to_owned(),
            role: Role::Teacher,
            assigned_room: String::new(),
        })
    );
    assert!(!result.used_dummy_hash);
    assert_eq!(directory.lookups(), vec!["username:contract-guru"]);
}

#[test]
fn verify_login_uses_the_real_hash_for_a_wrong_password() {
    let directory =
        FakeDirectory::with_account(account("acct-1", "contract-guru", Role::Teacher, true, 0));

    let result =
        password::verify_login(&directory, "contract-guru", "not-the-password").expect("lookup");

    assert_eq!(result.user, None);
    assert!(!result.used_dummy_hash);
}

#[test]
fn verify_login_uses_the_dummy_hash_for_unknown_accounts() {
    let directory = FakeDirectory::default();

    let result =
        password::verify_login(&directory, "contract-missing", "wrong-password").expect("lookup");

    assert_eq!(result.user, None);
    assert!(result.used_dummy_hash);
    assert_eq!(directory.lookups(), vec!["username:contract-missing"]);
}

#[test]
fn verify_login_uses_the_dummy_hash_for_inactive_accounts() {
    let directory = FakeDirectory::with_account(account(
        "acct-disabled",
        "contract-disabled",
        Role::Teacher,
        false,
        0,
    ));

    let result =
        password::verify_login(&directory, "contract-disabled", "ContractGuru!23").expect("lookup");

    assert_eq!(result.user, None);
    assert!(result.used_dummy_hash);
}

#[test]
fn verify_login_does_not_query_for_empty_or_oversized_usernames() {
    let directory = FakeDirectory::default();
    let oversized = "a".repeat(password::MAX_LOGIN_USERNAME_BYTES + 1);

    assert!(
        password::verify_login(&directory, "   ", "secret")
            .expect("lookup")
            .used_dummy_hash
    );
    assert!(
        password::verify_login(&directory, &oversized, "secret")
            .expect("lookup")
            .used_dummy_hash
    );
    assert!(directory.lookups().is_empty());
}

#[test]
fn verify_login_rejects_oversized_passwords_using_the_dummy_hash() {
    let directory =
        FakeDirectory::with_account(account("acct-1", "contract-guru", Role::Teacher, true, 0));
    let oversized = "x".repeat(password::MAX_LOGIN_PASSWORD_BYTES + 1);

    let result = password::verify_login(&directory, "contract-guru", &oversized).expect("lookup");

    assert_eq!(result.user, None);
    assert!(result.used_dummy_hash);
}

#[test]
fn verify_login_maps_directory_failures_to_a_sanitized_error() {
    let directory = FakeDirectory {
        fail: true,
        ..Default::default()
    };

    let error = password::verify_login(&directory, "contract-guru", "secret")
        .expect_err("directory failure must surface");

    assert_eq!(error, AuthError::DirectoryUnavailable);
    assert!(!format!("{error}").contains("directory unavailable"));
}

#[test]
fn new_account_password_validation_matches_the_documented_bounds() {
    assert!(password::validate_new_password("12345678").is_ok());
    assert_eq!(
        password::validate_new_password("short"),
        Err(password::PasswordPolicyError::TooShort)
    );
    let long = "x".repeat(password::MAX_PASSWORD_BYTES + 1);
    assert_eq!(
        password::validate_new_password(&long),
        Err(password::PasswordPolicyError::TooLong)
    );
}

// ---------------------------------------------------------------------------
// Signed sessions
// ---------------------------------------------------------------------------

#[test]
fn session_tokens_round_trip_and_resolve_against_the_account() {
    let signer = signer();
    let account = account("acct-1", "contract-guru", Role::Teacher, true, 4);
    let token = signer.sign(&account, 1_000_000).expect("sign");

    let claims = signer.verify(&token, 1_000_100).expect("valid token");
    assert_eq!(claims.id, "acct-1");
    assert_eq!(claims.username, "contract-guru");
    assert_eq!(claims.role, Role::Teacher);
    assert_eq!(claims.session_version, 4);
    assert_eq!(claims.issued_at_ms, 1_000_000);

    let directory = FakeDirectory::with_account(account);
    let user = signer
        .resolve_session(&token, 1_000_100, &directory)
        .expect("lookup")
        .expect("session");
    assert_eq!(user.id, "acct-1");
    assert_eq!(user.username, "contract-guru");
    assert_eq!(user.role, Role::Teacher);
}

#[test]
fn tampered_payload_or_signature_is_rejected() {
    let signer = signer();
    let account = account("acct-1", "contract-guru", Role::Teacher, true, 0);
    let token = signer.sign(&account, 1_000_000).expect("sign");
    let (payload, signature) = token.split_once('.').expect("token shape");

    let mut tampered_signature = signature.to_owned();
    let replacement = if tampered_signature.ends_with('A') {
        'B'
    } else {
        'A'
    };
    tampered_signature.pop();
    tampered_signature.push(replacement);
    assert!(signer
        .verify(&format!("{payload}.{tampered_signature}"), 1_000_100)
        .is_none());

    let forged_payload =
        base64url(r#"{"i":"acct-1","u":"contract-guru","r":"superadmin","sv":0,"t":1000000}"#);
    assert!(signer
        .verify(&format!("{forged_payload}.{signature}"), 1_000_100)
        .is_none());
}

#[test]
fn tokens_signed_with_a_different_secret_are_rejected() {
    let account = account("acct-1", "contract-guru", Role::Teacher, true, 0);
    let token = signer().sign(&account, 1_000_000).expect("sign");
    let other =
        SessionSigner::new(SecretString::new("ffffffffffffffffffffffffffffffff")).expect("secret");

    assert!(other.verify(&token, 1_000_100).is_none());
}

#[test]
fn expired_tokens_are_rejected_at_the_documented_boundary() {
    let signer = signer();
    let account = account("acct-1", "contract-guru", Role::Teacher, true, 0);
    let issued = 5_000_000;
    let token = signer.sign(&account, issued).expect("sign");
    let max_age_ms = SESSION_MAX_AGE_SECONDS * 1_000;

    assert!(signer.verify(&token, issued + max_age_ms).is_some());
    assert!(signer.verify(&token, issued + max_age_ms + 1).is_none());
}

#[test]
fn tokens_issued_far_in_the_future_are_rejected() {
    let signer = signer();
    let account = account("acct-1", "contract-guru", Role::Teacher, true, 0);
    let token = signer.sign(&account, 10_000_000).expect("sign");

    assert!(signer
        .verify(&token, 10_000_000 - session::FUTURE_SKEW_MS)
        .is_some());
    assert!(signer
        .verify(&token, 10_000_000 - session::FUTURE_SKEW_MS - 1)
        .is_none());
}

#[test]
fn malformed_tokens_are_rejected_without_panicking() {
    let signer = signer();
    for token in [
        "",
        ".",
        "only-payload",
        "payload.",
        ".signature",
        "not base64!.c2ln",
        "eyJpZCI6MX0.signature",
    ] {
        assert!(signer.verify(token, 1_000_000).is_none(), "token {token:?}");
    }
}

#[test]
fn session_resolution_rejects_disabled_deleted_and_revoked_accounts() {
    let signer = signer();
    let active = account("acct-1", "contract-guru", Role::Teacher, true, 2);
    let token = signer.sign(&active, 1_000_000).expect("sign");

    let disabled =
        FakeDirectory::with_account(account("acct-1", "contract-guru", Role::Teacher, false, 2));
    assert_eq!(
        signer
            .resolve_session(&token, 1_000_100, &disabled)
            .expect("lookup"),
        None
    );

    let deleted = FakeDirectory::default();
    assert_eq!(
        signer
            .resolve_session(&token, 1_000_100, &deleted)
            .expect("lookup"),
        None
    );

    // A password change bumps session_version and revokes older tokens.
    let revoked =
        FakeDirectory::with_account(account("acct-1", "contract-guru", Role::Teacher, true, 3));
    assert_eq!(
        signer
            .resolve_session(&token, 1_000_100, &revoked)
            .expect("lookup"),
        None
    );

    let current =
        FakeDirectory::with_account(account("acct-1", "contract-guru", Role::Teacher, true, 2));
    assert!(signer
        .resolve_session(&token, 1_000_100, &current)
        .expect("lookup")
        .is_some());
}

#[test]
fn session_resolution_returns_current_account_identity() {
    let signer = signer();
    let original = account("acct-1", "old-name", Role::Teacher, true, 1);
    let token = signer.sign(&original, 1_000_000).expect("sign");
    let renamed = account("acct-1", "new-name", Role::Superadmin, true, 1);

    let directory = FakeDirectory::with_account(renamed);
    let user = signer
        .resolve_session(&token, 1_000_100, &directory)
        .expect("lookup")
        .expect("session");
    assert_eq!(user.username, "new-name");
    assert_eq!(user.role, Role::Superadmin);
}

#[test]
fn session_resolution_maps_directory_failures() {
    let signer = signer();
    let account = account("acct-1", "contract-guru", Role::Teacher, true, 0);
    let token = signer.sign(&account, 1_000_000).expect("sign");

    let directory = FakeDirectory {
        fail: true,
        ..Default::default()
    };

    assert_eq!(
        signer.resolve_session(&token, 1_000_100, &directory),
        Err(AuthError::DirectoryUnavailable)
    );
}

#[test]
fn session_signer_refuses_missing_weak_or_hardcoded_secrets() {
    assert_eq!(
        SessionSigner::new(SecretString::new("")).expect_err("empty secret"),
        AuthError::MissingSessionSecret
    );
    assert_eq!(
        SessionSigner::new(SecretString::new("too-short")).expect_err("weak secret"),
        AuthError::WeakSessionSecret {
            min: session::MIN_SECRET_BYTES
        }
    );
    let exactly_min = "s".repeat(session::MIN_SECRET_BYTES);
    assert!(SessionSigner::new(SecretString::new(exactly_min)).is_ok());
}

#[test]
fn session_signer_debug_output_does_not_leak_the_secret() {
    let signer = signer();
    let debug = format!("{signer:?}");
    assert!(!debug.contains(SESSION_SECRET));
    assert!(debug.to_lowercase().contains("redacted"));
}

// ---------------------------------------------------------------------------
// Cookie attributes
// ---------------------------------------------------------------------------

#[test]
fn session_cookie_matches_the_documented_attributes() {
    let header = cookie::session_cookie_header("abc.def", false);
    assert_eq!(
        header,
        "__session=abc.def; Max-Age=43200; Path=/; HttpOnly; SameSite=Lax"
    );
    assert!(!header.contains("Secure"));
}

#[test]
fn production_session_cookie_is_secure() {
    let header = cookie::session_cookie_header("abc.def", true);
    assert!(header.starts_with("__session=abc.def; Max-Age=43200; Path=/; HttpOnly; SameSite=Lax"));
    assert!(header.ends_with("; Secure"));
    assert_eq!(COOKIE_NAME, "__session");
    assert_eq!(LEGACY_COOKIE_NAME, "examshield_session");
}

#[test]
fn clearing_removes_both_current_and_legacy_cookies() {
    let headers = cookie::cleared_session_cookie_headers(false);
    assert_eq!(headers.len(), 2);

    assert!(headers[0].starts_with("__session=; Max-Age=0; Path=/"));
    assert!(!headers[0].contains("Secure"));
    assert!(headers[1].starts_with("examshield_session=; Max-Age=0; Path=/"));

    let secure_headers = cookie::cleared_session_cookie_headers(true);
    assert!(secure_headers
        .iter()
        .all(|header| header.ends_with("; Secure")));
}

#[test]
fn session_cookie_is_parsed_from_a_cookie_header() {
    let header = "theme=dark; __session=abc.def; examshield_session=legacy";
    assert_eq!(
        cookie::session_token_from_header(Some(header)),
        Some("abc.def")
    );
    assert_eq!(cookie::parse_cookie(header, "theme"), Some("dark"));
    assert_eq!(cookie::session_token_from_header(Some("theme=dark")), None);
    assert_eq!(cookie::session_token_from_header(None), None);
    assert_eq!(
        cookie::session_token_from_header(Some("__session=")),
        None,
        "empty session cookie must not be treated as a token"
    );
    assert_eq!(
        cookie::session_token_from_header(Some("__session=\"quoted\"")),
        Some("quoted")
    );
}

#[test]
fn cookie_parser_ignores_lookalike_names() {
    assert_eq!(
        cookie::session_token_from_header(Some("x__session=bad; __session_extra=bad")),
        None
    );
}

// ---------------------------------------------------------------------------
// CSRF / same-origin validation
// ---------------------------------------------------------------------------

fn csrf_policy() -> CsrfPolicy {
    CsrfPolicy::new(["https://exam.example.com", "http://localhost:3000"]).expect("policy")
}

#[test]
fn safe_methods_do_not_require_an_origin() {
    let policy = csrf_policy();
    for method in ["GET", "HEAD", "OPTIONS", "get"] {
        assert!(policy.check(method, None, None, None).is_ok(), "{method}");
    }
}

#[test]
fn same_origin_mutations_are_allowed() {
    let policy = csrf_policy();
    assert!(policy
        .check(
            "POST",
            Some("https://exam.example.com"),
            None,
            Some("same-origin")
        )
        .is_ok());
    assert!(policy
        .check("POST", Some("http://localhost:3000"), None, None)
        .is_ok());
    assert!(policy
        .check("DELETE", Some("https://EXAM.example.com:443"), None, None)
        .is_ok());
}

#[test]
fn foreign_or_null_origins_are_rejected() {
    let policy = csrf_policy();
    for origin in [
        "https://evil.example",
        "https://exam.example.com.evil.example",
        "http://exam.example.com",
        "https://exam.example.com:8443",
        "null",
    ] {
        assert!(
            policy.check("POST", Some(origin), None, None).is_err(),
            "{origin}"
        );
    }
}

#[test]
fn referer_is_used_when_origin_is_missing() {
    let policy = csrf_policy();
    assert!(policy
        .check(
            "POST",
            None,
            Some("https://exam.example.com/teacher/login?next=%2Fteacher"),
            None
        )
        .is_ok());
    assert!(policy
        .check(
            "POST",
            None,
            Some("https://evil.example/teacher/login"),
            None
        )
        .is_err());
}

#[test]
fn missing_origin_and_referer_are_rejected_for_mutations() {
    let policy = csrf_policy();
    assert!(policy.check("POST", None, None, None).is_err());
    assert!(policy
        .check("PATCH", None, Some("not a url"), None)
        .is_err());
}

#[test]
fn cross_site_fetch_metadata_is_rejected_even_with_a_matching_origin() {
    let policy = csrf_policy();
    assert!(policy
        .check(
            "POST",
            Some("https://exam.example.com"),
            None,
            Some("cross-site")
        )
        .is_err());
}

#[test]
fn csrf_policy_requires_explicit_valid_origins() {
    assert!(CsrfPolicy::new(std::iter::empty::<&str>()).is_err());
    assert!(CsrfPolicy::new(["https://exam.example.com/path"]).is_err());
    assert!(CsrfPolicy::new(["exam.example.com"]).is_err());
    assert!(CsrfPolicy::new(["https://user@exam.example.com"]).is_err());
    assert!(CsrfPolicy::new(["ftp://exam.example.com"]).is_err());
}

// ---------------------------------------------------------------------------
// Role guards
// ---------------------------------------------------------------------------

fn user(role: Role) -> SessionUser {
    SessionUser {
        id: "acct-1".to_owned(),
        username: "contract".to_owned(),
        role,
        assigned_room: String::new(),
    }
}

#[test]
fn anonymous_callers_are_denied_teacher_and_superadmin_access() {
    let teacher_error = guards::require_teacher(None).expect_err("anonymous");
    assert_eq!(teacher_error.status, 401);
    assert_eq!(teacher_error.message, "Akses guru diperlukan.");

    let admin_error = guards::require_superadmin(None).expect_err("anonymous");
    assert_eq!(admin_error.status, 403);
    assert_eq!(admin_error.message, "Akses superadmin diperlukan.");
}

#[test]
fn teachers_and_superadmins_pass_the_teacher_guard() {
    assert!(guards::require_teacher(Some(&user(Role::Teacher))).is_ok());
    assert!(guards::require_teacher(Some(&user(Role::Superadmin))).is_ok());
}

#[test]
fn teachers_cannot_pass_the_superadmin_guard() {
    let error = guards::require_superadmin(Some(&user(Role::Teacher))).expect_err("teacher");
    assert_eq!(error.status, 403);
    assert_eq!(error.message, "Akses superadmin diperlukan.");
    assert!(guards::require_superadmin(Some(&user(Role::Superadmin))).is_ok());
}

#[test]
fn security_headers_match_the_inventory() {
    let headers: HashMap<_, _> = guards::security_headers().into_iter().collect();
    assert_eq!(headers.get("x-content-type-options"), Some(&"nosniff"));
    assert_eq!(
        headers.get("referrer-policy"),
        Some(&"strict-origin-when-cross-origin")
    );
    assert_eq!(headers.get("x-frame-options"), Some(&"DENY"));
    assert_eq!(guards::CACHE_CONTROL_NO_STORE, "no-store");
}

// ---------------------------------------------------------------------------
// Rate limiting
// ---------------------------------------------------------------------------

#[test]
fn rate_limit_allows_the_configured_number_then_blocks() {
    let limiter = rate_limit::RateLimiter::new();
    let key = rate_limit::rate_key("127.0.0.1", "login");

    for index in 0..3u32 {
        let decision = limiter.consume(&key, 3, Duration::from_secs(60));
        assert!(decision.allowed);
        assert_eq!(decision.remaining, 2 - index);
    }

    let blocked = limiter.consume(&key, 3, Duration::from_secs(60));
    assert!(!blocked.allowed);
    assert_eq!(blocked.remaining, 0);
    assert!((1..=60).contains(&blocked.retry_after_seconds));
}

#[test]
fn a_successful_login_reset_clears_the_bucket_immediately() {
    let limiter = rate_limit::RateLimiter::new();
    let key = rate_limit::rate_key("127.0.0.1", "login");

    limiter.consume(&key, 1, Duration::from_secs(60));
    assert!(!limiter.consume(&key, 1, Duration::from_secs(60)).allowed);

    limiter.reset(&key);
    assert!(limiter.consume(&key, 1, Duration::from_secs(60)).allowed);
}

#[test]
fn separate_rate_keys_do_not_share_counters() {
    let limiter = rate_limit::RateLimiter::new();

    assert!(
        limiter
            .consume(
                &rate_limit::rate_key("10.0.0.1", "login"),
                1,
                Duration::from_secs(60)
            )
            .allowed
    );
    assert!(
        limiter
            .consume(
                &rate_limit::rate_key("10.0.0.2", "login"),
                1,
                Duration::from_secs(60)
            )
            .allowed
    );
    assert!(
        !limiter
            .consume(
                &rate_limit::rate_key("10.0.0.1", "login"),
                1,
                Duration::from_secs(60)
            )
            .allowed
    );
}

#[test]
fn rate_limit_windows_expire() {
    let limiter = rate_limit::RateLimiter::new();
    let key = rate_limit::rate_key("192.168.1.5", "pin");

    assert!(limiter.consume(&key, 1, Duration::from_millis(25)).allowed);
    assert!(!limiter.consume(&key, 1, Duration::from_millis(25)).allowed);

    std::thread::sleep(Duration::from_millis(60));
    assert!(limiter.consume(&key, 1, Duration::from_millis(25)).allowed);
}

#[test]
fn rate_key_scopes_by_address_and_survives_unknown_addresses() {
    assert_eq!(rate_limit::rate_key("10.0.0.1", "login"), "login:10.0.0.1");
    assert_eq!(rate_limit::rate_key("", "login"), "login:unknown");
}

#[test]
fn login_rate_limit_constants_match_the_documented_baseline() {
    assert_eq!(rate_limit::LOGIN_IP_LIMIT, 20);
    assert_eq!(rate_limit::LOGIN_USER_LIMIT, 5);
    assert_eq!(rate_limit::LOGIN_WINDOW, Duration::from_secs(10 * 60));
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn base64url(value: &str) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    URL_SAFE_NO_PAD.encode(value.as_bytes())
}
