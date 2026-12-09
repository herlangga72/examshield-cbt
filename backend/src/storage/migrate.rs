//! Task B3: explicit, serialized SQL migration runner.
//!
//! Design rules:
//!
//! - The committed SQL migrations are compiled into the binary with
//!   [`include_str!`], so a deployed container cannot silently run a different
//!   file than the one that was reviewed.
//! - Every migration is identified by a stable version and a SHA-256 checksum
//!   of its exact SQL text. A ledger row whose checksum no longer matches is a
//!   fail-closed error, never a silent re-run.
//! - A run takes one `BEGIN IMMEDIATE` transaction for the whole pending set.
//!   SQLite/libSQL serializes writers, so concurrent runners cannot both apply
//!   a migration. Any failure rolls back all statements and the ledger rows in
//!   that run.
//! - Migrations are plain SQLite-compatible SQL. Statements are split locally
//!   because trigger bodies contain semicolons; the splitter tracks quotes,
//!   comments, and `CREATE TRIGGER ... BEGIN ... END` blocks.
//!
//! This module deliberately does not bootstrap an administrator. The admin
//! bootstrap is a separate idempotent command.

use std::collections::HashSet;

use thiserror::Error;

use super::{Row, SqlValue, StorageError, Store, Transaction, TransactionMode};

/// One reviewable SQL migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration<'a> {
    /// Stable ledger key, for example `0001_initial`.
    pub version: &'a str,
    /// Exact SQL text. The checksum is computed over the whole string.
    pub sql: &'a str,
}

/// The committed migration set, in ascending version order.
///
/// Adding a migration means committing the SQL file and appending it here so
/// the exact reviewed text is compiled into the migration command. This set
/// adds the rate-limit buckets (`0002`) and the monotonic monitoring revision
/// column and triggers (`0003`), makes legacy audit identifiers nullable
/// (`0004`) without rewriting any audit row, adds exam rooms (`0005`), stores
/// the editable supervision policy (`0006`), and denormalizes the attempt room
/// onto audit rows (`0007`) so room-scoped dashboards skip the attempts join.
pub const MIGRATIONS: &[Migration<'static>] = &[
    Migration {
        version: "0001_initial",
        sql: include_str!("../../migrations/0001_initial.sql"),
    },
    Migration {
        version: "0002_rate_limits",
        sql: include_str!("../../migrations/0002_rate_limits.sql"),
    },
    Migration {
        version: "0003_monitoring_revision",
        sql: include_str!("../../migrations/0003_monitoring_revision.sql"),
    },
    Migration {
        version: "0004_nullable_legacy_logs",
        sql: include_str!("../../migrations/0004_nullable_legacy_logs.sql"),
    },
    Migration {
        version: "0005_exam_room",
        sql: include_str!("../../migrations/0005_exam_room.sql"),
    },
    Migration {
        version: "0006_supervision_policy",
        sql: include_str!("../../migrations/0006_supervision_policy.sql"),
    },
    Migration {
        version: "0007_log_exam_room",
        sql: include_str!("../../migrations/0007_log_exam_room.sql"),
    },
];

/// Engine bookkeeping tables that may exist in a fresh hosted Turso database
/// before this runner has created anything.
///
/// The allowlist is exact on purpose: only names proven to be created by the
/// Turso/libSQL engine itself may be ignored. Anything else, including an
/// unknown `__turso_internal_*` name, still counts as an application table and
/// makes the run fail closed.
const SYSTEM_TABLES: &[&str] = &["__turso_internal_mvcc_meta"];

/// Returns the committed migration set.
pub fn embedded_migrations() -> &'static [Migration<'static>] {
    MIGRATIONS
}

/// Whether `name` is engine-owned bookkeeping rather than application schema.
fn is_system_table(name: &str) -> bool {
    name.starts_with("sqlite_") || SYSTEM_TABLES.contains(&name)
}

/// Outcome of one migration run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MigrationReport {
    /// Versions applied by this run, in order.
    pub applied: Vec<String>,
    /// Ledger rows that were already present and validated.
    pub already_applied: usize,
}

/// Sanitized migration failure. No variant contains SQL text or database
/// messages; only stable version identifiers.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MigrationError {
    #[error("storage operation failed")]
    Storage(#[from] StorageError),
    #[error("migration version is invalid")]
    InvalidVersion,
    #[error("duplicate migration version: {0}")]
    DuplicateVersion(String),
    #[error("migrations are not in ascending version order: {0}")]
    OutOfOrderMigrations(String),
    #[error("applied migration checksum does not match: {0}")]
    ChecksumMismatch(String),
    #[error("database contains an unmanaged schema")]
    UnmanagedSchema,
    #[error("database records an unknown migration: {0}")]
    UnknownAppliedMigration(String),
    #[error("database migration history is not a prefix of the committed set: {0}")]
    LedgerOutOfOrder(String),
    #[error("migration SQL is malformed")]
    MalformedSql,
}

/// Applies all pending migrations and records their checksums.
///
/// The caller passes the exact migration set it reviewed. An empty migration
/// set is valid only for an empty, unmanaged database; it creates no ledger.
pub async fn run_migrations(
    store: &Store,
    migrations: &[Migration<'_>],
) -> Result<MigrationReport, MigrationError> {
    validate_migrations(migrations)?;

    let transaction = store.begin(TransactionMode::Immediate).await?;
    match apply_pending(&transaction, migrations).await {
        Ok((applied, already_applied)) => {
            transaction.commit().await?;
            Ok(MigrationReport {
                applied,
                already_applied,
            })
        }
        Err(error) => {
            // Preserve the original failure if rollback itself fails.
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

/// Applies the committed migrations.
pub async fn run_embedded_migrations(store: &Store) -> Result<MigrationReport, MigrationError> {
    run_migrations(store, embedded_migrations()).await
}

struct AppliedMigration {
    version: String,
    checksum: String,
}

async fn apply_pending(
    transaction: &Transaction,
    migrations: &[Migration<'_>],
) -> Result<(Vec<String>, usize), MigrationError> {
    let applied = match read_ledger(transaction).await? {
        Some(rows) => rows,
        None => {
            // A database with tables but no ledger was created outside this
            // runner. Adopting it could silently skip or duplicate schema.
            if managed_table_count(transaction).await? > 0 {
                return Err(MigrationError::UnmanagedSchema);
            }
            Vec::new()
        }
    };

    for row in &applied {
        if !migrations.iter().any(|m| m.version == row.version) {
            return Err(MigrationError::UnknownAppliedMigration(row.version.clone()));
        }
    }

    for (index, row) in applied.iter().enumerate() {
        let migration = migrations
            .get(index)
            .ok_or_else(|| MigrationError::UnknownAppliedMigration(row.version.clone()))?;
        if migration.version != row.version {
            return Err(MigrationError::LedgerOutOfOrder(row.version.clone()));
        }
        if checksum_hex(migration.sql) != row.checksum {
            return Err(MigrationError::ChecksumMismatch(row.version.clone()));
        }
    }

    let already_applied = applied.len();
    let mut newly_applied = Vec::new();
    for migration in &migrations[already_applied..] {
        for statement in split_statements(migration.sql)? {
            transaction.execute(&statement, &[]).await?;
        }
        transaction
            .execute(
                "INSERT INTO schema_migrations (version, checksum) VALUES (?1, ?2)",
                &[
                    SqlValue::Text(migration.version.to_owned()),
                    SqlValue::Text(checksum_hex(migration.sql)),
                ],
            )
            .await?;
        newly_applied.push(migration.version.to_owned());
    }

    Ok((newly_applied, already_applied))
}

async fn read_ledger(
    transaction: &Transaction,
) -> Result<Option<Vec<AppliedMigration>>, StorageError> {
    let row = transaction
        .query_one(
            "SELECT count(*) AS total FROM sqlite_master \
             WHERE type = 'table' AND name = 'schema_migrations'",
            &[],
        )
        .await?
        .ok_or(StorageError::Internal)?;
    if row.integer("total").unwrap_or_default() == 0 {
        return Ok(None);
    }

    let rows = transaction
        .query(
            "SELECT version, checksum FROM schema_migrations ORDER BY version",
            &[],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(AppliedMigration {
                version: required_text(row, "version")?,
                checksum: required_text(row, "checksum")?,
            })
        })
        .collect::<Result<Vec<_>, StorageError>>()
        .map(Some)
}

/// Counts tables that represent application schema. Engine-owned tables
/// (`sqlite_*` and the exact Turso system allowlist) are not our schema.
async fn managed_table_count(transaction: &Transaction) -> Result<i64, StorageError> {
    let rows = transaction
        .query("SELECT name FROM sqlite_master WHERE type = 'table'", &[])
        .await?;
    let mut total = 0i64;
    for row in &rows {
        let name = required_text(row, "name")?;
        if !is_system_table(&name) {
            total += 1;
        }
    }
    Ok(total)
}

fn required_text(row: &Row, column: &str) -> Result<String, StorageError> {
    row.text(column)
        .map(str::to_owned)
        .ok_or(StorageError::Internal)
}

fn validate_migrations(migrations: &[Migration<'_>]) -> Result<(), MigrationError> {
    let mut seen = HashSet::new();
    let mut previous: Option<&str> = None;

    for migration in migrations {
        if !is_valid_version(migration.version) {
            return Err(MigrationError::InvalidVersion);
        }
        if !seen.insert(migration.version) {
            return Err(MigrationError::DuplicateVersion(
                migration.version.to_owned(),
            ));
        }
        if let Some(previous) = previous {
            if previous > migration.version {
                return Err(MigrationError::OutOfOrderMigrations(
                    migration.version.to_owned(),
                ));
            }
        }
        previous = Some(migration.version);
    }

    Ok(())
}

fn is_valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 128
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

/// Splits a migration file into individual SQLite statements.
///
/// Semicolons inside single/double/backtick/bracketed literals, comments, and
/// `CREATE TRIGGER ... BEGIN ... END` bodies do not terminate a statement.
/// Comment-only and whitespace-only fragments are discarded.
pub fn split_statements(sql: &str) -> Result<Vec<String>, MigrationError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Normal,
        SingleQuote,
        DoubleQuote,
        Backtick,
        Bracket,
        LineComment,
        BlockComment,
    }

    let chars: Vec<char> = sql.chars().collect();
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut has_code = false;
    let mut trigger_keyword = false;
    let mut trigger_depth = 0usize;
    let mut case_depth = 0usize;
    let mut mode = Mode::Normal;
    let mut index = 0usize;

    while index < chars.len() {
        let character = chars[index];
        match mode {
            Mode::Normal => match character {
                '-' if chars.get(index + 1) == Some(&'-') => {
                    current.push_str("--");
                    index += 2;
                    mode = Mode::LineComment;
                }
                '/' if chars.get(index + 1) == Some(&'*') => {
                    current.push_str("/*");
                    index += 2;
                    mode = Mode::BlockComment;
                }
                '\'' => {
                    current.push(character);
                    index += 1;
                    has_code = true;
                    mode = Mode::SingleQuote;
                }
                '"' => {
                    current.push(character);
                    index += 1;
                    has_code = true;
                    mode = Mode::DoubleQuote;
                }
                '`' => {
                    current.push(character);
                    index += 1;
                    has_code = true;
                    mode = Mode::Backtick;
                }
                '[' => {
                    current.push(character);
                    index += 1;
                    has_code = true;
                    mode = Mode::Bracket;
                }
                ';' if trigger_depth == 0 => {
                    push_statement(&mut statements, &current, has_code);
                    current.clear();
                    has_code = false;
                    trigger_keyword = false;
                    case_depth = 0;
                    index += 1;
                }
                ';' => {
                    current.push(character);
                    index += 1;
                }
                _ if character.is_ascii_alphanumeric() || character == '_' => {
                    let start = index;
                    while index < chars.len()
                        && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
                    {
                        index += 1;
                    }
                    let word: String = chars[start..index].iter().collect();
                    current.push_str(&word);
                    has_code = true;
                    match word.to_ascii_uppercase().as_str() {
                        "TRIGGER" => trigger_keyword = true,
                        "BEGIN" if trigger_keyword => trigger_depth += 1,
                        "CASE" if trigger_keyword => case_depth += 1,
                        "END" if trigger_keyword => {
                            if case_depth > 0 {
                                case_depth -= 1;
                            } else {
                                trigger_depth = trigger_depth.saturating_sub(1);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {
                    if !character.is_whitespace() {
                        has_code = true;
                    }
                    current.push(character);
                    index += 1;
                }
            },
            Mode::SingleQuote => {
                current.push(character);
                index += 1;
                if character == '\'' {
                    if chars.get(index) == Some(&'\'') {
                        current.push('\'');
                        index += 1;
                    } else {
                        mode = Mode::Normal;
                    }
                }
            }
            Mode::DoubleQuote => {
                current.push(character);
                index += 1;
                if character == '"' {
                    if chars.get(index) == Some(&'"') {
                        current.push('"');
                        index += 1;
                    } else {
                        mode = Mode::Normal;
                    }
                }
            }
            Mode::Backtick => {
                current.push(character);
                index += 1;
                if character == '`' {
                    if chars.get(index) == Some(&'`') {
                        current.push('`');
                        index += 1;
                    } else {
                        mode = Mode::Normal;
                    }
                }
            }
            Mode::Bracket => {
                current.push(character);
                index += 1;
                if character == ']' {
                    if chars.get(index) == Some(&']') {
                        current.push(']');
                        index += 1;
                    } else {
                        mode = Mode::Normal;
                    }
                }
            }
            Mode::LineComment => {
                current.push(character);
                index += 1;
                if character == '\n' {
                    mode = Mode::Normal;
                }
            }
            Mode::BlockComment => {
                current.push(character);
                index += 1;
                if character == '*' && chars.get(index) == Some(&'/') {
                    current.push('/');
                    index += 1;
                    mode = Mode::Normal;
                }
            }
        }
    }

    if matches!(
        mode,
        Mode::SingleQuote | Mode::DoubleQuote | Mode::Backtick | Mode::Bracket | Mode::BlockComment
    ) || trigger_depth != 0
    {
        return Err(MigrationError::MalformedSql);
    }

    push_statement(&mut statements, &current, has_code);
    Ok(statements)
}

fn push_statement(statements: &mut Vec<String>, current: &str, has_code: bool) {
    let trimmed = current.trim();
    if has_code && !trimmed.is_empty() {
        statements.push(trimmed.to_owned());
    }
}

/// Lowercase SHA-256 checksum of the exact migration text.
pub fn checksum_hex(text: &str) -> String {
    let digest = sha256(text.as_bytes());
    let mut output = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        // Writing to a String cannot fail.
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn sha256(input: &[u8]) -> [u8; 32] {
    const INITIAL_STATE: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    const ROUND_CONSTANTS: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut state = INITIAL_STATE;
    let bit_length = (input.len() as u64).wrapping_mul(8);
    let mut message = input.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());

    for chunk in message.chunks_exact(64) {
        let mut schedule = [0u32; 64];
        for (word_index, word) in chunk.chunks_exact(4).enumerate() {
            schedule[word_index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for word_index in 16..64 {
            let s0 = schedule[word_index - 15].rotate_right(7)
                ^ schedule[word_index - 15].rotate_right(18)
                ^ (schedule[word_index - 15] >> 3);
            let s1 = schedule[word_index - 2].rotate_right(17)
                ^ schedule[word_index - 2].rotate_right(19)
                ^ (schedule[word_index - 2] >> 10);
            schedule[word_index] = schedule[word_index - 16]
                .wrapping_add(s0)
                .wrapping_add(schedule[word_index - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for round in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(ROUND_CONSTANTS[round])
                .wrapping_add(schedule[round]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(majority);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut digest = [0u8; 32];
    for (chunk, word) in digest.chunks_exact_mut(4).zip(state) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(
            checksum_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            checksum_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            checksum_hex("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn splitter_keeps_trigger_bodies_together() {
        let sql = "CREATE TABLE t (id TEXT);\n\
                   -- a comment; with a semicolon\n\
                   CREATE TRIGGER t_reject_delete\n\
                   BEFORE DELETE ON t\n\
                   BEGIN\n\
                       SELECT RAISE(ABORT, 'semicolon; in a string');\n\
                   END;\n\
                   CREATE INDEX t_idx ON t (id);";
        let statements = split_statements(sql).expect("split sql");
        assert_eq!(statements.len(), 3, "{statements:#?}");
        assert!(statements[0].starts_with("CREATE TABLE t"));
        assert!(statements[1].starts_with("-- a comment"));
        assert!(statements[1].contains("CREATE TRIGGER"));
        assert!(statements[1].ends_with("END"));
        assert_eq!(statements[2], "CREATE INDEX t_idx ON t (id)");
    }

    #[test]
    fn splitter_ignores_comment_and_whitespace_only_fragments() {
        let statements =
            split_statements("-- first;\n;  /* block ; */\n; SELECT 1; -- tail;").expect("split");
        assert_eq!(statements, vec!["SELECT 1".to_owned()]);
    }

    #[test]
    fn splitter_rejects_unterminated_literals() {
        assert_eq!(
            split_statements("SELECT 'unterminated"),
            Err(MigrationError::MalformedSql)
        );
        assert_eq!(
            split_statements("CREATE TRIGGER x BEGIN SELECT 1;"),
            Err(MigrationError::MalformedSql)
        );
    }

    #[test]
    fn migration_versions_are_validated() {
        assert!(validate_migrations(&[]).is_ok());
        assert_eq!(
            validate_migrations(&[Migration {
                version: "",
                sql: "SELECT 1"
            }]),
            Err(MigrationError::InvalidVersion)
        );
        assert_eq!(
            validate_migrations(&[
                Migration {
                    version: "0002_b",
                    sql: "SELECT 1"
                },
                Migration {
                    version: "0001_a",
                    sql: "SELECT 1"
                }
            ]),
            Err(MigrationError::OutOfOrderMigrations("0001_a".to_owned()))
        );
        assert_eq!(
            validate_migrations(&[
                Migration {
                    version: "0001_a",
                    sql: "SELECT 1"
                },
                Migration {
                    version: "0001_a",
                    sql: "SELECT 2"
                }
            ]),
            Err(MigrationError::DuplicateVersion("0001_a".to_owned()))
        );
    }

    #[test]
    fn system_table_allowlist_is_exact() {
        assert!(is_system_table("sqlite_sequence"));
        assert!(is_system_table("__turso_internal_mvcc_meta"));
        assert!(!is_system_table("__turso_internal_unproven"));
        assert!(
            !is_system_table("sqliteXshadow"),
            "only the reserved `sqlite_` prefix is engine-owned"
        );
        assert!(!is_system_table("accounts"));
    }

    #[test]
    fn committed_migrations_are_present_and_checksummed() {
        let migrations = embedded_migrations();
        assert_eq!(migrations.len(), 7);
        assert_eq!(migrations[0].version, "0001_initial");
        assert_eq!(migrations[1].version, "0002_rate_limits");
        assert_eq!(migrations[2].version, "0003_monitoring_revision");
        assert_eq!(migrations[3].version, "0004_nullable_legacy_logs");
        assert_eq!(migrations[4].version, "0005_exam_room");
        assert_eq!(migrations[5].version, "0006_supervision_policy");
        assert_eq!(migrations[6].version, "0007_log_exam_room");
        for migration in migrations {
            assert_eq!(checksum_hex(migration.sql).len(), 64);
        }
        assert!(migrations[0].sql.contains("CREATE TABLE schema_migrations"));
        assert!(migrations[1]
            .sql
            .contains("CREATE TABLE rate_limit_buckets"));
        assert!(migrations[2]
            .sql
            .contains("CREATE TABLE monitoring_revision"));
        assert!(migrations[2].sql.contains("ADD COLUMN revision"));
        assert!(migrations[3]
            .sql
            .contains("CREATE TABLE logs_0004_nullable"));
        assert!(migrations[4].sql.contains("ADD COLUMN exam_room"));
    }
}
