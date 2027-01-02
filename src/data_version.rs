//! A version of stored data: a short text that is another one after every committed write, for "no changes" answers.
//!
//! [`DataVersion::read`] asks PostgreSQL for it in one small query. Give it to `delivery::VersionTag::of_view` and an
//! unchanged read is a `304` before its work is done. There are two ways to get one, behind the same type:
//!
//! | Way | A read costs | A write costs | For |
//! | --- | --- | --- | --- |
//! | [`DataVersion::computed`] | a scan of the named tables | nothing | small tables; no migration |
//! | [`DataVersion::counted`] | a few index entries | a counter update per statement | large tables, one version per tenant |
//!
//! The counters need [`SCHEMA`] and one call for each table in the app's own migration:
//!
//! ```sql
//! select keel_data_version_watch('items', 'item', 'tenant_id'); -- the last one only for a version per tenant
//! ```
//!
//! [`SharedReads`] lets many pollers share one query. Three rules are the caller's:
//!
//! - Read the version **before** the rows, from the same server. The other order puts the new version on old rows.
//! - What is not in the tables goes into the tag beside the version: the date, a file, a setting.
//! - Every table an answer reads must be in the version. [`DataVersion::assert_covers`] tests that.
//!
//! `docs/data-version.md` has the measured costs and what holds with partitions, replicas, bulk loads and restores.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sqlx::{AssertSqlSafe, Connection as _, PgConnection, PgPool};
use tokio::sync::OnceCell;
use tokio::time::Instant;

/// The migration that makes the counter table and its functions: copy it into the app's migrations. Only
/// [`DataVersion::counted`] needs it.
pub const SCHEMA: &str =
    include_str!("../migrations/postgres/20270101000001_keel_data_version.sql");

/// When the server started, and so another text after a restore of the whole server or a failover, where counters and
/// transaction numbers can come back with other data.
const SERVER: &str = "extract(epoch from pg_postmaster_start_time())::text";

/// Why there is no version.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Error {
    /// [`DataVersion::computed`] was given no table, so nothing could ever change the version.
    NoTables,
    /// No table is watched for this source: a wrong name, or the app's migration did not run.
    NotWatched(&'static str),
    /// The database failed. Shared, because one query answers many callers.
    Database(Arc<sqlx::Error>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTables => f.write_str("a data version needs at least one table"),
            Self::NotWatched(source) => {
                write!(f, "no table is watched for the data version `{source}`")
            }
            Self::Database(_) => f.write_str("the data version could not be read"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NoTables | Self::NotWatched(_) => None,
            Self::Database(cause) => Some(&**cause),
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(cause: sqlx::Error) -> Self {
        Self::Database(Arc::new(cause))
    }
}

/// What a version covers, and how it is made.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DataVersion(Way);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Way {
    Computed(&'static [&'static str]),
    Counted {
        source: &'static str,
        part: Option<Box<str>>,
    },
}

impl DataVersion {
    /// Computed on read from every row of `tables`, each written as in SQL (`item`, `app."Item"`).
    ///
    /// It needs no migration and costs writers nothing; a read scans the tables, about 2 ms for 5,000 rows.
    #[must_use]
    pub const fn computed(tables: &'static [&'static str]) -> Self {
        Self(Way::Computed(tables))
    }

    /// The counters of `source`, all parts together: the first argument of `keel_data_version_watch`.
    #[must_use]
    pub const fn counted(source: &'static str) -> Self {
        Self(Way::Counted { source, part: None })
    }

    /// The counters of one part of `source`, such as a tenant. A write to another part does not move it.
    ///
    /// `part` is the text PostgreSQL has for the value of the part column, for a UUID lower case with hyphens.
    /// Another spelling of the same id finds no counter and would never see a change.
    #[must_use]
    pub fn counted_for(source: &'static str, part: &str) -> Self {
        Self(Way::Counted {
            source,
            part: Some(part.into()),
        })
    }

    /// The version now. Compare it only for equality; the text has no other meaning.
    ///
    /// Read the rows after it, never before, and from the same server.
    ///
    /// # Errors
    ///
    /// See [`Error`]. There is no version then: answer in full, or fail.
    pub async fn read(&self, connection: &mut PgConnection) -> Result<String, Error> {
        match &self.0 {
            Way::Computed([]) => Err(Error::NoTables),
            Way::Computed(tables) => {
                // `tableoid`: two partitions can each have a row at the same place from the same transaction.
                let each: Vec<String> = tables
                    .iter()
                    .map(|table| {
                        format!(
                            "(select concat(count(*), '-', sum(hashtextextended(\
                             concat(tableoid, ' ', ctid, ' ', xmin), 0))) from {table})"
                        )
                    })
                    .collect();
                let sql = format!("select concat_ws('.', {SERVER}, {})", each.join(", "));
                // The names are `'static`: the app's own text, never a request's.
                Ok(sqlx::query_scalar(AssertSqlSafe(sql))
                    .fetch_one(connection)
                    .await?)
            }
            Way::Counted { source, part } => {
                // The table's oid: it is another one after the table was dropped and restored. The sum is NULL, and
                // with it the text, when the source has no row; the part '' always has one.
                let parts = if part.is_some() {
                    "and part in ('', $2)"
                } else {
                    "and $2::text is null"
                };
                let sql = format!(
                    "select {SERVER} || '.' || 'keel_data_version'::regclass::oid || '.' || sum(n) \
                     from keel_data_version where source = $1 {parts}"
                );
                let counted: Option<String> = sqlx::query_scalar(AssertSqlSafe(sql))
                    .bind(source)
                    .bind(part.as_deref())
                    .fetch_one(connection)
                    .await?;
                let counted = counted.ok_or(Error::NotWatched(source))?;
                // Two tenants can have the same count, and one person can belong to both.
                Ok(match part {
                    None => format!("{source}.{counted}"),
                    Some(part) => format!("{source}.{counted}.{part}"),
                })
            }
        }
    }

    /// Runs `answer` and fails when it read a table that this version does not cover; for the tests of a service.
    ///
    /// No list is compared: PostgreSQL says what was read. Inside a transaction it keeps a lock on every table that a
    /// statement names, directly, through a view or in a function that ran, also when the plan never came to that
    /// table because another one was empty. Its counts of scans are added for reads in a rolled-back savepoint,
    /// whose locks are gone. What is covered comes from the list of [`computed`](Self::computed), or from the triggers
    /// that are in the database.
    ///
    /// It sees only statements that run, on this connection. Call it once for each shape of the answer (each filter that
    /// adds a query), with data that makes every query and function run.
    ///
    /// # Panics
    ///
    /// When a table is not covered, when `answer` read no table or ended the transaction (then nothing is proven), when
    /// the connection is already in a transaction that touched tables (so lock-only reads on them cannot be seen), or
    /// when the database fails.
    pub async fn assert_covers<T>(
        &self,
        connection: &mut PgConnection,
        answer: impl AsyncFnOnce(&mut PgConnection) -> T,
    ) -> T {
        let mut transaction = must(connection.begin().await);
        let (began, before) = must(reads(&mut transaction).await);
        if !before.is_empty() {
            must(transaction.rollback().await);
            panic!(
                "the connection is already in a transaction that touched tables, \
                 so lock-only reads cannot be seen"
            );
        }
        let answered = answer(&mut transaction).await;
        let (ended, after) = must(reads(&mut transaction).await);
        assert_eq!(
            began, ended,
            "the answer ended the transaction, so what it read before is not known"
        );
        let read: Vec<i64> = after.into_keys().collect();
        let missing = if read.is_empty() {
            Vec::new()
        } else {
            must(self.not_covered(&mut transaction, &read).await)
        };
        must(transaction.rollback().await);
        assert!(!read.is_empty(), "the answer read no table");
        assert!(
            missing.is_empty(),
            "the answer reads tables that its version does not cover: {}",
            missing.join(", ")
        );
        answered
    }

    /// The names of those of `read` whose writes would stay hidden.
    async fn not_covered(
        &self,
        connection: &mut PgConnection,
        read: &[i64],
    ) -> Result<Vec<String>, sqlx::Error> {
        match &self.0 {
            // A table's partitions and heirs are read with it.
            Way::Computed(tables) => {
                sqlx::query_scalar(
                    "with recursive covered (relid) as ( \
                         select name::regclass::oid from unnest($2::text[]) as name \
                         union select inhrelid from pg_inherits join covered on inhparent = relid) \
                     select relid::oid::regclass::text from unnest($1::int8[]) as relid \
                     where relid::oid not in (select relid from covered) order by 1",
                )
                .bind(read)
                .bind(tables)
                .fetch_all(connection)
                .await
            }
            // Insert, delete, update and truncate are the bits 4, 8, 16 and 32 of `tgtype`. A partition needs triggers
            // of its own, as a write can name it. `tgargs` holds the arguments, each ended by a zero byte.
            Way::Counted { source, .. } => {
                sqlx::query_scalar(
                    "select relid::oid::regclass::text from unnest($1::int8[]) as relid \
                     where relid::oid <> 'keel_data_version'::regclass and 60 is distinct from ( \
                         select bit_or(tgtype::int) & 60 from pg_trigger \
                         where tgrelid = relid::oid and tgenabled in ('O', 'A') \
                             and tgfoid = 'keel_data_version_bump()'::regprocedure \
                             and split_part(encode(tgargs, 'escape'), '\\000', 1) = $2) \
                     order by 1",
                )
                .bind(read)
                .bind(source)
                .fetch_all(connection)
                .await
            }
        }
    }

    /// Fails when `write` does not move this version at its commit, and only then; for the tests of a service.
    ///
    /// `write` runs twice, each time in a transaction: one is rolled back, one is committed after another connection
    /// has read the version. Call it for each kind of write the answer depends on. The pool needs two connections, and
    /// nothing else may write meanwhile.
    ///
    /// # Panics
    ///
    /// When the version moves before the commit or after the rollback, when it stays the same after the commit, or when
    /// the database fails.
    pub async fn assert_moves(&self, pool: &PgPool, write: impl AsyncFn(&mut PgConnection)) {
        let mut reader = must(pool.acquire().await);
        let before = must(self.read(&mut reader).await);

        let mut undone = must(pool.begin().await);
        write(&mut undone).await;
        must(undone.rollback().await);
        let after = must(self.read(&mut reader).await);
        assert_eq!(before, after, "a write that was rolled back moved it");

        let mut late = must(pool.begin().await);
        write(&mut late).await;
        if let Some(during) = must(self.read_unless_locked(&mut reader).await) {
            assert_eq!(before, during, "the write moved it before its commit");
        }
        must(late.commit().await);
        let after = must(self.read(&mut reader).await);
        assert_ne!(before, after, "the write stayed hidden");
    }

    /// `None` when a table is locked against reads, as after a `TRUNCATE`: then nobody reads a version either.
    async fn read_unless_locked(
        &self,
        connection: &mut PgConnection,
    ) -> Result<Option<String>, Error> {
        const LOCK_NOT_AVAILABLE: &str = "55P03";

        let mut transaction = connection.begin().await?;
        sqlx::query("set local lock_timeout = '200ms'")
            .execute(&mut *transaction)
            .await?;
        let found = self.read(&mut transaction).await;
        transaction.rollback().await?;
        match found {
            Err(Error::Database(cause))
                if cause
                    .as_database_error()
                    .and_then(sqlx::error::DatabaseError::code)
                    .is_some_and(|code| code == LOCK_NOT_AVAILABLE) =>
            {
                Ok(None)
            }
            found => found.map(Some),
        }
    }
}

/// The result, or a panic with the cause: only for the assertions.
fn must<T, E: fmt::Debug>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(cause) => panic!("the database failed: {cause:?}"),
    }
}

/// The open transaction, and for each table of the app that it locks or has scanned the number of scans.
async fn reads(connection: &mut PgConnection) -> Result<(String, BTreeMap<i64, i64>), sqlx::Error> {
    let transaction = sqlx::query_scalar(
        "select virtualtransaction from pg_locks \
         where pid = pg_backend_pid() and locktype = 'virtualxid' and granted",
    )
    .fetch_one(&mut *connection)
    .await?;
    let tables: Vec<(i64, i64)> = sqlx::query_as(
        "select pg_class.oid::int8, \
             coalesce(pg_stat_get_xact_numscans(pg_class.oid), 0) + coalesce(( \
                 select sum(pg_stat_get_xact_numscans(indexrelid)) from pg_index where indrelid = pg_class.oid \
             ), 0)::int8 \
         from pg_class join pg_namespace on pg_namespace.oid = relnamespace \
         where relkind in ('r', 'p', 'm', 'f') and relpersistence <> 't' \
             and nspname not in ('pg_catalog', 'information_schema', 'pg_toast') \
             and pg_class.oid is distinct from to_regclass('keel_data_version')",
    )
    .fetch_all(&mut *connection)
    .await?;
    let locked: Vec<i64> = sqlx::query_scalar(
        "select distinct relation::int8 from pg_locks \
         where pid = pg_backend_pid() and locktype = 'relation' and granted \
             and database = (select oid from pg_database where datname = current_database())",
    )
    .fetch_all(connection)
    .await?;
    let tables = tables
        .into_iter()
        .filter_map(|(table, scans)| {
            // A lock counts as one more, so a table that was only locked differs from one that was not.
            let seen = scans + i64::from(locked.contains(&table));
            (seen > 0).then_some((table, seen))
        })
        .collect();
    Ok((transaction, tables))
}

/// One query for all who ask for the same version at the same time, and never an answer from before they asked.
///
/// A caller gets a version whose query **began after the call**. So whoever writes and then asks, on this instance or
/// any other, never hears "no changes" for their own write, and nobody has to clear anything after a write. There is no
/// stale time to choose. What it adds is waiting: until the query that runs is done and `every` is over, counted from
/// its start, and then for the next query, which the caller shares with everybody who came meanwhile.
///
/// One process runs at most one query per [`DataVersion`] at a time and starts at most one in each `every`, whatever
/// the number of pollers. A lone caller does not wait when the last query began longer ago than that. A clone shares the
/// queries.
///
/// Do not hold a connection of the same pool while you wait here: the query needs one. A caller that leaves stops
/// nothing for the others.
#[derive(Debug, Clone)]
pub struct SharedReads(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    pool: PgPool,
    every: Duration,
    lines: Mutex<Lines>,
}

#[derive(Debug, Default)]
struct Lines {
    by_version: HashMap<DataVersion, Arc<Line>>,
    /// The number of lines at which the idle ones are removed.
    sweep_at: usize,
}

/// The callers of one version.
#[derive(Debug, Default)]
struct Line {
    /// Those who wait for a query that has not begun.
    next: Mutex<Option<Arc<Batch>>>,
    /// Held while a query runs; when the last one began.
    running: tokio::sync::Mutex<Option<Instant>>,
}

type Batch = OnceCell<Result<Arc<str>, Error>>;

impl SharedReads {
    /// Queries run on `pool`, for one version at most one in each `every`. 100 ms is a fair start for pages that poll
    /// every few seconds; zero only joins the callers that wait at the same time.
    ///
    /// The pool must lead to one server, the one the rows are read from after it.
    #[must_use]
    pub fn new(pool: PgPool, every: Duration) -> Self {
        Self(Arc::new(Inner {
            pool,
            every,
            lines: Mutex::default(),
        }))
    }

    /// The version at a moment after this call began.
    ///
    /// # Errors
    ///
    /// See [`Error`]; everybody who shares the query gets the same one.
    pub async fn read(&self, version: &DataVersion) -> Result<Arc<str>, Error> {
        let line = self.line(version);
        let batch = Arc::clone(unpoisoned(&line.next).get_or_insert_default());
        // One of the callers runs this. When that one leaves, another takes over and starts again.
        batch
            .get_or_init(async || {
                let mut began = line.running.lock().await;
                if let Some(began) = *began {
                    tokio::time::sleep_until(began + self.0.every).await;
                }
                // Who comes from here on may have written after the query began, and gets the next one.
                unpoisoned(&line.next).take_if(|next| Arc::ptr_eq(next, &batch));
                *began = Some(Instant::now());
                let mut connection = self.0.pool.acquire().await?;
                Ok(version.read(&mut connection).await?.into())
            })
            .await
            .clone()
    }

    fn line(&self, version: &DataVersion) -> Arc<Line> {
        let mut lines = unpoisoned(&self.0.lines);
        if let Some(line) = lines.by_version.get(version) {
            return Arc::clone(line);
        }
        if lines.by_version.len() >= lines.sweep_at {
            let every = self.0.every;
            lines.by_version.retain(|_, line| {
                // A line that nobody holds is not locked.
                Arc::strong_count(line) > 1
                    || line
                        .running
                        .try_lock()
                        .is_ok_and(|began| began.is_some_and(|began| began.elapsed() < every))
            });
            lines.sweep_at = (lines.by_version.len() * 2).max(64);
        }
        let line = Arc::<Line>::default();
        lines.by_version.insert(version.clone(), Arc::clone(&line));
        line
    }
}

/// The locks here guard single assignments, so a panic elsewhere leaves them whole.
fn unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
