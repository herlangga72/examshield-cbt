# Auth core wiring notes (Task C1)

This module is dependency-injected and intentionally does not own the account
repository, HTTP handlers, or router. It was validated out-of-tree because
`Cargo.toml`, `Cargo.lock`, and `src/lib.rs` are owned by the coordinator.

## Cargo.toml dependencies

```toml
argon2 = "0.5"
base64 = "0.22"
hmac = "0.12"
rand_core = { version = "0.6", features = ["getrandom"] }
sha2 = "0.10"
# serde, serde_json, thiserror are already present.
```

`rand_core` must enable `getrandom`; argon2's default features do not pull that
in, and `SaltString::generate` needs an OS RNG.

## Module wiring

In `backend/src/lib.rs` add:

```rust
pub mod auth;
```

No other module ordering constraint exists. `auth` imports `SecretString` from
`crate::config`.

## Configuration

Add explicit fields to `Config` (no fallback values):

- `session_secret: SecretString` from `SESSION_SECRET`
- `cookie_secure: bool` from `COOKIE_SECURE` (default true in production)
- `allowed_origins: Vec<String>` from `PUBLIC_ORIGIN` (comma separate if the
  deployment has more than one trusted origin)

Build the runtime objects once at startup:

```rust
let auth = AuthConfig::new(config.session_secret.clone(), config.cookie_secure, config.allowed_origins)?;
let signer = auth.signer()?;
let csrf = auth.csrf_policy()?;
```

`AuthConfig::new` fails closed on a missing/weak secret or an empty/invalid
origin list. Do not add a development secret.

## Account repository boundary (Task C2)

Implement `auth::AccountDirectory` on the repository adapter:

```rust
impl AccountDirectory for AccountRepository {
    type Error = StorageError;
    fn find_by_username(&self, normalized: &str) -> Result<Option<AccountRecord>, StorageError>;
    fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, StorageError>;
}
```

`AccountRecord` needs `id`, `username`, `role`, `active`, `session_version`, and
`password_hash`. Never return `password_hash` to clients.

## Handler flow

`POST /api/login`

1. Apply `rate_limit::login_ip_key(address)` with `LOGIN_IP_LIMIT` /
   `LOGIN_WINDOW` before parsing JSON; on denial return `429` with
   `Retry-After: {retry_after_seconds}` and the documented Indonesian message.
2. Parse JSON; malformed input returns the existing 400 contract.
3. Apply `rate_limit::login_user_key(address, username)` with
   `LOGIN_USER_LIMIT`.
4. Call `password::verify_login(&repository, username, password)`. On `None`
   return 401 `Username atau Password Guru Salah!`. On `AuthError` return a
   sanitized 500.
5. On success reset both buckets, call `signer.sign(&account, now_ms)`,
   return `{ok:true,user:{id,username,role}}` and
   `Set-Cookie: cookie::session_cookie_header(&token, cookie_secure)`.

`POST /api/logout`

1. Run `csrf.check(method, origin, referer, sec_fetch_site)` first.
2. Append every value from `cookie::cleared_session_cookie_headers(cookie_secure)`.
3. Return `{ok:true}`.

`GET /api/session`

1. Resolve via `signer.resolve_cookie_session(cookie_header, now_ms, &repository)`.
2. Return `{user: user|null}`; invalid/revoked tokens yield `null`.

Every other unsafe cookie-authenticated request runs the same CSRF check before
its handler. Protected handlers then call `guards::require_teacher` /
`require_superadmin` and translate `AuthzError` to `{message}` with its status.

## Response headers

- Apply `guards::SECURITY_HEADERS` to all responses.
- Apply `guards::CACHE_CONTROL_NO_STORE` to `/api/*`.
- Reject CSRF failures with 403 and `{message:"Permintaan lintas asal ditolak.","code":"csrf-rejected"}`.

## Known limitations / release gates

- Account persistence and route handlers are not part of this task, so no
  end-to-end login is claimed.
- The rate limiter is per-instance. It is the legacy-compatible baseline only;
  Task C1's production gate still requires a shared limiter across instances or
  a reviewed protective alternative.
- `Origin`/`Referer` is mandatory for unsafe methods. Non-browser clients must
  send `Origin` or be handled by a separately reviewed policy.
- HSTS/CSP and trusted-client-address handling remain router/infrastructure
  work.
- Timing equalization is best-effort (dummy Argon2id path plus constant-time
  HMAC comparison); the tests prove the dummy path executes, not statistical
  indistinguishability.
