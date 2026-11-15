# Turso Rust client and transaction spike

Status: **Local and hosted Singapore transaction spikes passed.** Production readiness is not claimed: container, application-level race, and deployment gates remain.

Date: 2026-11-15
Owner: Task B2 (`backend/src/storage/**`, `backend/tests/turso_compat.rs`)

## Client choice

- Crate: official [`libsql`](https://crates.io/crates/libsql) Rust client,
  pinned exactly to `0.10.0` in `backend/Cargo.toml` and `backend/Cargo.lock`.
  The hosted compatibility spike subsequently passed against the Singapore test database.
- Features: `default-features = false`, `remote`, `tls`. The remote client uses
  the Hrana protocol over HTTPS and rustls. No OpenSSL, no C SQLite, and no
  local replica in a production build.
- `test-local` feature: enables `libsql/core` (local SQLite) **only** for
  compatibility tests. `backend/tests/turso_compat.rs` reaches it through a
  self dev-dependency. Production `cargo build --release --locked` does not
  enable this feature; `Store::open_local` is compiled out.
- URL policy: only `libsql://` and `https://` are accepted. `http://` and URLs
  with embedded userinfo are rejected so credentials and SQL never travel in
  clear text. The token is held in `SecretString`, whose `Debug` output is
  `[redacted]`.

## Adapter contract

`backend/src/storage/turso.rs` exposes a deliberately small surface:

- `Store::connect_remote(url, token)` owns one reusable remote client.
- `Store::execute(sql, &[SqlValue])` and `Store::query/query_one` bind every
  value as a parameter. Callers cannot smuggle values through SQL string
  concatenation for normal data access.
- `Store::begin(TransactionMode)` opens an explicit transaction.
- `Store::atomic(mode, closure)` is the required primitive for conditional
  state changes. It performs `BEGIN IMMEDIATE` (or the requested mode), runs the
  read/condition/mutation inside the transaction, commits only on success, and
  explicitly rolls back on any closure error.
- Constraint failures map to `StorageError::Conflict`; transport/TLS failures
  map to `Unavailable`; everything else is `Internal`. No variant carries a
  driver message, SQL text, hostname, or token. Only the sanitized category is
  logged.
- `Row` copies driver values into an application-owned type, so domain modules
  do not depend on `libsql` types.

### Transaction and retry semantics reviewed

Source inspection of `libsql` 0.10.0 establishes the intended behavior; both
local and hosted suites have now exercised the transaction cases:

- Remote `transaction_with_behavior` sends `BEGIN DEFERRED|IMMEDIATE|EXCLUSIVE`
  on a dedicated Hrana stream; `commit`/`rollback` finalize that stream.
- Each transaction opens its own stream, so concurrent transactions on one
  `Store` use separate server-side streams. A stream serializes its own
  requests with a mutex.
- Dropping a remote transaction attempts a best-effort rollback. That is not a
  correctness guarantee after a transport failure, so application code must use
  `Store::atomic` (explicit rollback on every error path).
- The Hrana path contains no automatic request retry. Callers must not blindly
  retry non-idempotent writes; retries may re-run only a conditional operation
  that re-reads authoritative state or an operation with a durable idempotency
  key.
- Authorization, deadlines, locks, and account revocation must read the remote
  primary through this adapter, never a local replica.

## Local verification (performed)

Commands:

```text
cargo test --manifest-path backend/Cargo.toml
cargo test --manifest-path backend/Cargo.toml --test turso_compat
cargo fmt --manifest-path backend/Cargo.toml --check
cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings
cargo build --manifest-path backend/Cargo.toml --release --locked
```

The compatibility suite was run five consecutive times after the fix:
**7 passed, 0 failed, 1 ignored** each run; each run took about 0.05-0.07 s.
The ignored test is the hosted spike.

| Check | Result |
|---|---|
| Parameterized insert/read with a SQL-injection-shaped value | Pass (local) |
| Indexed read on `(state, updated_at, id)` | Pass (local) |
| `rollback` removes an uncommitted insert | Pass (local) |
| Duplicate primary key maps to `Conflict`, original row unchanged | Pass (local) |
| Two independent connections race one conditional transition | Exactly one winner; final version `1` (local) |
| Failed multi-statement transaction leaves no partial insert | Pass (local) |
| Dropping an uncommitted transaction rolls back | Pass (local) |
| Unsafe cleanup identifiers rejected | Pass |
| Remote endpoint, TLS, hosted transaction and concurrent-writer behavior | Pass (Singapore test database) |

The full ordinary suite (Task B1 health/routing plus storage unit tests and the
local compatibility suite) also passes with no remote credentials.

`cargo build --release --locked` succeeds without the `test-local` feature.
The release dependency directory contains `libsql`, `libsql_hrana`, and
`libsql_sqlite3_parser`, but not `libsql-sys` or local SQLite, confirming that
the test-only local backend is not part of the production build.

## Hosted Turso gate: passed

On 2026-11-15 the opt-in remote spike passed against the designated Singapore test database in 4.83 seconds. The test reported successful cleanup of its uniquely named table. The runner supplied test credentials privately from the local environment file, confirmed the test name and Singapore region, and did not print credentials. This is not an end-to-end performance benchmark.

### Initial blocked attempt (historical)

No `TURSO_TEST_DATABASE_URL`, `TURSO_TEST_AUTH_TOKEN`, or
`TURSO_TEST_CONFIRM_SINGAPORE` were present in the process environment. The
variables were checked by name only; `.env` was not opened and no value was
printed or transmitted.

The remote test fails closed:

```text
cargo test --manifest-path backend/Cargo.toml --test turso_compat \
  remote_turso_spike -- --ignored --exact --nocapture
```

Without credentials it panics with:

```text
TURSO_TEST_DATABASE_URL is required for the remote Turso spike.
Remote tests were not run; production readiness is not claimed.
```

To run it, an operator must supply a test-only database and explicitly confirm
the region:

- `TURSO_TEST_DATABASE_URL` (must be `libsql://` or `https://`, a `.turso.io`
  host, and not contain `prod`)
- `TURSO_TEST_AUTH_TOKEN`
- `TURSO_TEST_CONFIRM_SINGAPORE=1`

Safety properties of the remote test:

- The URL is refused if it equals `TURSO_DATABASE_URL`.
- The URL must contain `.turso.io` and must not contain `prod`.
- Every run creates one table named `b2_turso_spike_<pid>_<nanos>`.
- A `TableGuard` validates the identifier against a strict prefix/charset rule
  and drops **only** that table. Explicit cleanup runs even when assertions
  panic (via `catch_unwind`); `Drop` is a best-effort fallback.
- No URL, token, row value, or driver message is printed. Only pass/fail and
  elapsed time are reported.

The following checks were subsequently exercised by the successful hosted spike:

1. Connect and TLS to the actual Singapore endpoint.
2. Parameterized insert and indexed read.
3. Explicit rollback removes an inserted row.
4. Duplicate primary key is rejected without changing the original row.
5. Two independent connections racing one conditional transition produce
   exactly one winner and one committed state transition.
6. A failed multi-statement transaction leaves no partial commit.
7. The cleanup guard drops only the unique test table.

If any hosted transaction invariant fails, stop and return a design decision.
Do not replace the conditional transaction with an unprotected read-then-write,
and do not fall back to Firestore or a local production database.

## Remaining gates and follow-ups

- Repeat the hosted spike in the final container environment as part of staging validation.
- Verify the same client/configuration inside the final container image
  (`docker build` and endpoint access from the container), not only on the host.
- Verify retry and connection lifecycle behavior for the chosen Cloud Run
  concurrency settings; the client itself adds no retries.
- Task B3 must build migrations and bootstrap on this `Store` interface and
  prove at-most-one-live-attempt under real concurrent writers. Local evidence
  here is necessary but not sufficient for that gate.
- No production database was contacted, no production resource was changed,
  and no deployment was performed.
