//! Named demo sets alongside real rows in PostgreSQL.
//!
//! Give each participating table an `origin text` column. NULL means real, and a nonempty
//! set name means demo. Keep names stable and reserve the column for trusted writers.
//! Register application fixtures with [`Registry`], bind [`Origin::as_sql`] on insert and
//! use [`stable_id`] with a unique constraint and `ON CONFLICT DO NOTHING` for repeatable seeds.
//! The application owns the insert statements and their transaction.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use sqlx::{AssertSqlSafe, Connection, PgConnection};

/// Provenance of one row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin<'a> {
    /// A normal application row.
    Real,
    /// A row owned by the named set.
    Demo(&'a str),
}

impl<'a> Origin<'a> {
    /// Value to bind to the nullable `origin` column.
    #[must_use]
    pub const fn as_sql(self) -> Option<&'a str> {
        match self {
            Self::Real => None,
            Self::Demo(name) => Some(name),
        }
    }
}

/// Application fixtures or seed functions indexed by set name.
pub struct Registry<'a, T>(BTreeMap<&'a str, T>);

impl<'a, T> Registry<'a, T> {
    /// Build a registry, returning `None` for a duplicate, blank or NUL-containing name.
    pub fn new(entries: impl IntoIterator<Item = (&'a str, T)>) -> Option<Self> {
        let mut sets = BTreeMap::new();
        for (name, value) in entries {
            if name.trim().is_empty() || name.contains('\0') || sets.insert(name, value).is_some() {
                return None;
            }
        }
        Some(Self(sets))
    }

    /// Look up the fixture and the origin to use for all its rows.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<(Origin<'a>, &T)> {
        self.0
            .get_key_value(name)
            .map(|(&set, value)| (Origin::Demo(set), value))
    }
}

/// A stable hexadecimal SHA-256 id over the set's big-endian byte length, set and key.
/// Use a distinct key per logical row within a set.
#[must_use]
pub fn stable_id(set: &str, key: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hash = Sha256::new();
    hash.update((set.len() as u64).to_be_bytes());
    hash.update(set);
    hash.update(key);
    let digest: [u8; 32] = hash.finalize().into();
    let mut id = String::with_capacity(digest.len() * 2);
    for byte in digest {
        id.push(char::from(HEX[usize::from(byte >> 4)]));
        id.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    id
}

/// Counts in one table at one point in the transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Counts {
    /// Rows in the requested set.
    pub demo: i64,
    /// Rows without a demo origin.
    pub real: i64,
    /// Rows belonging to other sets.
    pub other: i64,
}

/// Evidence for one table, in caller-supplied order.
#[derive(Debug)]
pub struct Removal {
    /// Application table name.
    pub table: String,
    /// Counts before any delete.
    pub before: Counts,
    /// Counts after all deletes and deferred triggers.
    pub after: Counts,
}

/// Why removal could not commit.
#[derive(Debug)]
pub enum RemoveError {
    /// Missing set or tables, or an unsupported identifier.
    InvalidInput,
    /// A database operation failed.
    Database(sqlx::Error),
    /// Counts for the first table that violated the removal conditions.
    UnsafeCounts(Removal),
}

impl From<sqlx::Error> for RemoveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl std::fmt::Display for RemoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput => f.write_str("invalid demo set or table list"),
            Self::Database(error) => write!(f, "demo removal failed: {error}"),
            Self::UnsafeCounts(row) => write!(f, "unsafe demo removal: {row:?}"),
        }
    }
}

impl std::error::Error for RemoveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

async fn counts(db: &mut PgConnection, table: &str, set: &str) -> Result<Counts, sqlx::Error> {
    let (demo, real, other) = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT count(*) FILTER (WHERE origin = $1),
                count(*) FILTER (WHERE origin IS NULL),
                count(*) FILTER (WHERE origin <> $1) FROM \"{table}\""
    )))
    .bind(set)
    .fetch_one(db)
    .await?;
    Ok(Counts { demo, real, other })
}

/// Delete a named set in one transaction. Supply unqualified table names, children first,
/// including every table reachable by a cascade or trigger. Use a trusted search path and
/// a role that sees all rows.
///
/// The proof is by counts, so it does not see a real row that stays but changes: a swapped
/// row, or a link into the set that `ON DELETE SET NULL` or a trigger clears. Forbid links
/// from real rows to demo rows in the application, or give them `RESTRICT`, which fails here.
///
/// # Errors
///
/// Invalid input, database failures, remaining set rows or a changed real or other-set
/// count in any table abort the transaction.
pub async fn remove(
    db: &mut PgConnection,
    set: &str,
    tables: &[&str],
) -> Result<Vec<Removal>, RemoveError> {
    // Quoted, single PostgreSQL identifiers only. Reject names PostgreSQL would truncate.
    // All are checked before the transaction: an early return would leave earlier tables locked.
    let unsupported =
        |table: &&str| table.is_empty() || table.len() > 63 || table.contains(['"', '\0', '.']);
    if set.trim().is_empty()
        || set.contains('\0')
        || tables.is_empty()
        || tables.iter().any(unsupported)
    {
        return Err(RemoveError::InvalidInput);
    }
    let mut tx = db.begin().await?;
    let mut report = Vec::with_capacity(tables.len());
    for &table in tables {
        sqlx::query(AssertSqlSafe(format!(
            "LOCK TABLE \"{table}\" IN SHARE ROW EXCLUSIVE MODE"
        )))
        .execute(&mut *tx)
        .await?;
    }
    for &table in tables {
        report.push(counts(&mut tx, table, set).await?);
    }
    for &table in tables {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM \"{table}\" WHERE origin = $1"
        )))
        .bind(set)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
        .execute(&mut *tx)
        .await?;
    let mut removals = Vec::with_capacity(tables.len());
    for (&table, before) in tables.iter().zip(report) {
        let after = counts(&mut tx, table, set).await?;
        let row = Removal {
            table: table.to_owned(),
            before,
            after,
        };
        if after.demo != 0 || after.real != before.real || after.other != before.other {
            tx.rollback().await?;
            return Err(RemoveError::UnsafeCounts(row));
        }
        removals.push(row);
    }
    tx.commit().await?;
    Ok(removals)
}
