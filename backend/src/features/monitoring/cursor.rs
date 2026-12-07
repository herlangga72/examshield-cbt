//! Validated opaque snapshot cursors.
//!
//! A cursor captures three things:
//!
//! 1. the listing mode (`full`, `open`, or `delta`),
//! 2. the inclusive upper watermark `(key, id)` captured when the snapshot
//!    started, and
//! 3. the exclusive lower position `(key, id)` of the last row already sent.
//!
//! Keyset pagination on `(key, id)` is stable when several rows share a
//! timestamp: the tie-breaker is the primary-key `id`, so no row can be skipped
//! or repeated *inside* one page drain. The upper watermark keeps rows written
//! during the drain from moving the snapshot boundary.
//!
//! ## Consistency limit
//!
//! The existing schema has no monotonic row version and no per-row commit
//! sequence. This module therefore cannot mathematically prove that a row
//! updated after the watermark was captured with an `updated_at` *earlier*
//! than that watermark (for example because of clock regression) will be seen.
//! Detected cases are reported as a [`crate::monitoring::repository::GapReason`]
//! and the caller must not advance its permanent watermark. See the repository
//! docs for the exact guarantee and the residual limitation.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};

use super::time::parse_utc_iso;

/// Default page size for `GET /api/attempts`-style reads.
pub const DEFAULT_PAGE_SIZE: usize = 200;
/// Hard upper bound for one page.
pub const MAX_PAGE_SIZE: usize = 500;
/// Cursor format version. Unknown versions are rejected.
pub const CURSOR_VERSION: u8 = 1;
/// Defensive limit on an opaque token before base64 decoding.
const MAX_TOKEN_LENGTH: usize = 4_096;
/// Defensive limit on an identifier copied into a cursor.
const MAX_ID_LENGTH: usize = 128;

/// Which stable ordering a page uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Listing {
    /// Teacher attempt list, ascending `(created_at, id)`.
    Full,
    /// Monitoring open list, ascending `(deadline, id)`.
    Open,
    /// Changed attempts, ascending `(updated_at, id)`.
    Delta,
}

impl Listing {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Open => "open",
            Self::Delta => "delta",
        }
    }
}

/// A key value carried in a cursor. ISO keys compare lexicographically because
/// the persisted representation is fixed-width UTC; integer keys are deadlines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum CursorKey {
    Iso(String),
    Integer(i64),
}

impl CursorKey {
    fn validate(&self, listing: Listing) -> Result<(), CursorError> {
        match (listing, self) {
            (Listing::Full | Listing::Delta, Self::Iso(value)) => {
                if value.len() < 20 || value.len() > 40 || parse_utc_iso(value).is_none() {
                    return Err(CursorError::InvalidKey);
                }
            }
            (Listing::Open, Self::Integer(value)) => {
                if *value <= 0 {
                    return Err(CursorError::InvalidKey);
                }
            }
            _ => return Err(CursorError::ListingKeyMismatch),
        }
        Ok(())
    }

    fn sort_rank(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Iso(left), Self::Iso(right)) => Some(left.cmp(right)),
            (Self::Integer(left), Self::Integer(right)) => Some(left.cmp(right)),
            _ => None,
        }
    }
}

/// Decoded cursor state. Constructed only through [`SnapshotCursor::initial`]
/// or [`SnapshotCursor::decode`], both of which validate the values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotCursor {
    pub version: u8,
    pub listing: Listing,
    pub bound_key: CursorKey,
    pub bound_id: String,
    /// Maximum SQLite `rowid` observed when the watermark was captured.
    /// Used only to detect an insert whose timestamp regressed below the
    /// watermark while the snapshot was being drained.
    pub bound_rowid: Option<i64>,
    /// Lower key. `None` means from the beginning of the snapshot.
    pub after_key: Option<CursorKey>,
    /// `Some(id)` means the tuple `(after_key, id)` is exclusive.
    /// `None` with `after_key = Some(key)` means `key` itself is inclusive,
    /// which is used for the first delta page so equal timestamps are not lost.
    pub after_id: Option<String>,
    pub page_size: usize,
    /// Exact status filter applied by the caller after paging the raw rows.
    pub status: Option<String>,
}

impl SnapshotCursor {
    /// Creates a fresh snapshot cursor.
    #[allow(clippy::too_many_arguments)]
    pub fn initial(
        listing: Listing,
        bound_key: CursorKey,
        bound_id: String,
        bound_rowid: Option<i64>,
        after_key: Option<CursorKey>,
        after_id: Option<String>,
        page_size: usize,
        status: Option<String>,
    ) -> Result<Self, CursorError> {
        let cursor = Self {
            version: CURSOR_VERSION,
            listing,
            bound_key,
            bound_id,
            bound_rowid,
            after_key,
            after_id,
            page_size,
            status,
        };
        cursor.validate()?;
        Ok(cursor)
    }

    /// Decodes and validates an opaque token from a client.
    pub fn decode(token: &str) -> Result<Self, CursorError> {
        let token = token.trim();
        if token.is_empty() || token.len() > MAX_TOKEN_LENGTH {
            return Err(CursorError::Malformed);
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(token)
            .map_err(|_| CursorError::Malformed)?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| CursorError::Malformed)?;
        cursor.validate()?;
        Ok(cursor)
    }

    /// Encodes the cursor as a URL-safe, unpadded opaque token.
    pub fn encode(&self) -> Result<String, CursorError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| CursorError::Malformed)?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Advances the lower position after a page was emitted.
    pub fn advance(mut self, key: CursorKey, id: String) -> Result<Self, CursorError> {
        if id.is_empty() || id.len() > MAX_ID_LENGTH {
            return Err(CursorError::InvalidId);
        }
        match key.sort_rank(&self.bound_key) {
            Some(std::cmp::Ordering::Greater) => return Err(CursorError::InvalidLowerBound),
            Some(std::cmp::Ordering::Equal) if id.as_str() > self.bound_id.as_str() => {
                return Err(CursorError::InvalidLowerBound);
            }
            Some(_) => {}
            None => return Err(CursorError::ListingKeyMismatch),
        }
        if let (Some(current_key), Some(current_id)) = (&self.after_key, &self.after_id) {
            match key.sort_rank(current_key) {
                Some(std::cmp::Ordering::Less) => return Err(CursorError::InvalidLowerBound),
                Some(std::cmp::Ordering::Equal) if id.as_str() <= current_id.as_str() => {
                    return Err(CursorError::InvalidLowerBound);
                }
                Some(_) => {}
                None => return Err(CursorError::ListingKeyMismatch),
            }
        }
        self.after_key = Some(key);
        self.after_id = Some(id);
        self.validate()?;
        Ok(self)
    }

    fn validate(&self) -> Result<(), CursorError> {
        if self.version != CURSOR_VERSION {
            return Err(CursorError::UnsupportedVersion);
        }
        if !(1..=MAX_PAGE_SIZE).contains(&self.page_size) {
            return Err(CursorError::InvalidPageSize);
        }
        if self.bound_id.is_empty() || self.bound_id.len() > MAX_ID_LENGTH {
            return Err(CursorError::InvalidId);
        }
        if let Some(rowid) = self.bound_rowid {
            if rowid < 0 {
                return Err(CursorError::InvalidLowerBound);
            }
        }
        self.bound_key.validate(self.listing)?;

        match (&self.after_key, &self.after_id) {
            (None, None) => {}
            (Some(key), None) => {
                key.validate(self.listing)?;
                // The inclusive-key form is only used for the first delta page.
                if self.listing != Listing::Delta {
                    return Err(CursorError::InvalidLowerBound);
                }
            }
            (Some(key), Some(id)) => {
                key.validate(self.listing)?;
                if id.is_empty() || id.len() > MAX_ID_LENGTH {
                    return Err(CursorError::InvalidId);
                }
                match key.sort_rank(&self.bound_key) {
                    Some(std::cmp::Ordering::Greater) => {
                        return Err(CursorError::InvalidLowerBound)
                    }
                    Some(_) => {}
                    None => return Err(CursorError::ListingKeyMismatch),
                }
            }
            (None, Some(_)) => return Err(CursorError::InvalidLowerBound),
        }

        if let Some(status) = &self.status {
            if status.is_empty()
                || status.len() > 20
                || !status
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            {
                return Err(CursorError::InvalidStatus);
            }
        }

        Ok(())
    }
}

/// Cursor validation failure. Messages are coarse on purpose; a malformed
/// cursor is a client error and must not disclose internal state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorError {
    Malformed,
    UnsupportedVersion,
    InvalidPageSize,
    InvalidId,
    InvalidKey,
    InvalidLowerBound,
    InvalidStatus,
    ListingKeyMismatch,
}

impl CursorError {
    pub fn message(self) -> &'static str {
        "Cursor tidak valid."
    }
}

impl std::fmt::Display for CursorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for CursorError {}

/// Clamps a caller-supplied limit to the contract range.
pub fn clamp_page_size(requested: Option<usize>) -> usize {
    match requested {
        Some(value) => value.clamp(1, MAX_PAGE_SIZE),
        None => DEFAULT_PAGE_SIZE,
    }
}
