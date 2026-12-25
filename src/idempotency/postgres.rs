//! A [`Store`] in PostgreSQL: keys and answers survive a restart and are shared by every instance.
//!
//! The app applies [`SCHEMA`] with its own migrations and passes its pool. With [`PostgresStore::done_in`] the key is
//! marked as done in the transaction that does the work, so there is no moment where the thing exists and the key
//! does not. `docs/idempotency.md` says what to choose.

use std::fmt;
use std::future::Future;
use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};
use time::{Duration, OffsetDateTime};

use super::{
    Begin, Claim, DEFAULT_UNKNOWN_LIFETIME, Fingerprint, Key, Sealed, Store, StoreError,
    StoredResponse,
};
use crate::clock::Clock;

/// The migration that makes the store's table and sequence: copy it into the app's migrations.
pub const SCHEMA: &str =
    include_str!("../../migrations/postgres/20261225000001_keel_idempotency.sql");

/// How long a run holds its key unless [`PostgresStore::lease`] says otherwise: twice
/// [`DEFAULT_RUN_MAX`](super::DEFAULT_RUN_MAX).
pub const DEFAULT_LEASE: Duration = Duration::minutes(10);

/// One statement deletes at most this many expired keys.
const PURGE_BATCH: u64 = 1000;

/// How often a row that vanishes between the insert and the read is tried again.
const BEGIN_TRIES: u8 = 3;

/// A [`Store`] in the table `keel_idempotency_key`.
///
/// Times come from the injected [`Clock`], so the clocks of the instances must agree to well within the lease.
/// Unlike [`MemoryStore`](super::MemoryStore) it has no bound per caller: limit the request rate in front of it, and
/// call [`purge`](PostgresStore::purge) on a timer.
#[derive(Clone)]
pub struct PostgresStore {
    pool: PgPool,
    lifetime: Duration,
    unknown_lifetime: Duration,
    lease: Duration,
    commits_with_work: bool,
    clock: Arc<dyn Clock>,
}

/// Without the pool: its options hold the password.
impl fmt::Debug for PostgresStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresStore")
            .field("lifetime", &self.lifetime)
            .field("unknown_lifetime", &self.unknown_lifetime)
            .field("lease", &self.lease)
            .field("commits_with_work", &self.commits_with_work)
            .finish_non_exhaustive()
    }
}

impl PostgresStore {
    /// Keeps a key for `lifetime`. A key with an unknown outcome is kept for [`DEFAULT_UNKNOWN_LIFETIME`], or
    /// `lifetime` when that is shorter; a run holds its key for [`DEFAULT_LEASE`].
    #[must_use]
    pub fn new(pool: PgPool, lifetime: Duration, clock: Arc<dyn Clock>) -> Self {
        Self {
            pool,
            lifetime,
            unknown_lifetime: DEFAULT_UNKNOWN_LIFETIME.min(lifetime),
            lease: DEFAULT_LEASE,
            commits_with_work: false,
            clock,
        }
    }

    /// How long a run holds its key. It must be longer than
    /// [`Idempotency::run_max`](super::Idempotency::run_max): after it, a run that is not done counts as dead.
    #[must_use]
    pub fn lease(mut self, lease: Duration) -> Self {
        self.lease = lease;
        self
    }

    /// As [`MemoryStore::unknown_lifetime`](super::MemoryStore::unknown_lifetime), for a run that was stopped or
    /// failed. A run that ended with its process keeps its key for the whole lifetime.
    #[must_use]
    pub fn unknown_lifetime(mut self, lifetime: Duration) -> Self {
        self.unknown_lifetime = lifetime;
        self
    }

    /// Says that **every** route on this store calls [`done_in`](PostgresStore::done_in) in the transaction of its
    /// work and does nothing outside it. Then a key that is not done has done nothing: it is taken again when its
    /// lease is over, and no outcome is ever unknown.
    ///
    /// Wrong for a route that sends a mail or a payment: its work would run twice.
    #[must_use]
    pub fn commits_with_work(mut self) -> Self {
        self.commits_with_work = true;
        self
    }

    /// Mark the key of `claim` as done, inside the transaction of the work: `&mut *transaction`.
    ///
    /// # Errors
    ///
    /// When `claim` no longer holds the key, or the database fails. Then roll the transaction back.
    pub async fn done_in(connection: &mut PgConnection, claim: &Claim) -> Result<(), StoreError> {
        let done = sqlx::query(
            "update keel_idempotency_key set state = 'done' \
             where scope = $1 and token = $2 and state = 'running'",
        )
        .bind(scope(&claim.key))
        .bind(token(claim)?)
        .execute(connection)
        .await
        .map_err(failed)?;
        one_row(done.rows_affected())
    }

    /// Delete the expired keys, in small batches; the number deleted. Call it on a timer.
    ///
    /// # Errors
    ///
    /// When the database fails.
    pub async fn purge(&self) -> Result<u64, StoreError> {
        let mut all = 0;
        loop {
            let deleted = sqlx::query(
                "delete from keel_idempotency_key where ctid in ( \
                     select ctid from keel_idempotency_key where expires_at <= $1 \
                     limit 1000 for update skip locked)",
            )
            .bind(self.clock.now())
            .execute(&self.pool)
            .await
            .map_err(failed)?
            .rows_affected();
            all += deleted;
            if deleted < PURGE_BATCH {
                return Ok(all);
            }
        }
    }

    /// [`Store::begin`]: take the key in one statement, or read why it is taken.
    async fn take(&self, key: &Key, fingerprint: Fingerprint) -> Result<Begin, StoreError> {
        let scope = scope(key);
        for _ in 0..BEGIN_TRIES {
            let now = self.clock.now();
            let leased_until = now.saturating_add(self.lease);
            let expires_at = now.saturating_add(self.lifetime.max(self.lease));
            let started: Option<i64> = sqlx::query_scalar(
                "insert into keel_idempotency_key as held \
                     (scope, caller, method, path, token, fingerprint, leased_until, expires_at) \
                 values ($1, $2, $3, $4, nextval('keel_idempotency_token'), $5, $6, $7) \
                 on conflict (scope) do update set \
                     token = excluded.token, fingerprint = excluded.fingerprint, \
                     leased_until = excluded.leased_until, expires_at = excluded.expires_at, \
                     state = 'running', status = null, header_names = null, header_values = null, body = null \
                 where held.expires_at <= $8 \
                     or ($9 and held.state = 'running' and held.leased_until <= $8 \
                         and held.fingerprint = excluded.fingerprint) \
                 returning token",
            )
            .bind(&scope)
            .bind(key.caller.id())
            .bind(key.method.as_str())
            .bind(&key.path)
            .bind(&fingerprint.0[..])
            .bind(leased_until)
            .bind(expires_at)
            .bind(now)
            .bind(self.commits_with_work)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
            if let Some(token) = started {
                return u64::try_from(token).map(Begin::Started).map_err(failed);
            }
            let held = sqlx::query(
                "select fingerprint, state, leased_until, status, header_names, header_values, body \
                 from keel_idempotency_key where scope = $1 and expires_at > $2",
            )
            .bind(&scope)
            .bind(now)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
            // Gone in between: released, expired or purged. Insert again.
            if let Some(row) = held {
                return read(&row, fingerprint, now);
            }
        }
        Err(StoreError(
            "the key was taken and freed again and again".to_owned(),
        ))
    }
}

impl Store for PostgresStore {
    fn begin(
        &self,
        key: &Key,
        fingerprint: Fingerprint,
    ) -> impl Future<Output = Result<Begin, StoreError>> + Send {
        self.take(key, fingerprint)
    }

    async fn complete(
        &self,
        claim: &Claim,
        answer: Option<StoredResponse>,
    ) -> Result<(), StoreError> {
        let status = answer
            .as_ref()
            .map(|answer| i16::try_from(answer.status.as_u16()))
            .transpose()
            .map_err(failed)?;
        let (names, values): (Option<Vec<&str>>, Option<Vec<&[u8]>>) = answer
            .as_ref()
            .map(|answer| {
                answer
                    .headers
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_bytes()))
                    .unzip()
            })
            .unzip();
        let completed = sqlx::query(
            "update keel_idempotency_key \
             set state = 'done', status = $3, header_names = $4, header_values = $5, body = $6, expires_at = $7 \
             where scope = $1 and token = $2 and state <> 'unknown'",
        )
        .bind(scope(&claim.key))
        .bind(token(claim)?)
        .bind(status)
        .bind(names)
        .bind(values)
        .bind(answer.as_ref().map(|answer| &answer.body[..]))
        // As in `MemoryStore`, the lifetime of an answer starts when the run ends.
        .bind(self.clock.now().saturating_add(self.lifetime))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        one_row(completed.rows_affected())
    }

    async fn release(&self, claim: &Claim) -> Result<(), StoreError> {
        sqlx::query(
            "delete from keel_idempotency_key where scope = $1 and token = $2 and state = 'running'",
        )
        .bind(scope(&claim.key))
        .bind(token(claim)?)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Hands the write to a task of the current runtime. When that is lost, the end of the lease says the same.
    fn seal(&self, claim: &Claim, why: Sealed) {
        // A committed key is done already, and any other did nothing: the lease frees it.
        if self.commits_with_work {
            return;
        }
        let Ok(token) = token(claim) else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let scope = scope(&claim.key);
        let pool = self.pool.clone();
        let (state, lifetime) = match why {
            Sealed::NotStored => ("done", self.lifetime),
            Sealed::Unknown => ("unknown", self.unknown_lifetime),
        };
        let expires_at = self.clock.now().saturating_add(lifetime);
        runtime.spawn(async move {
            let sealed = sqlx::query(
                "update keel_idempotency_key set state = $3, expires_at = $4 \
                 where scope = $1 and token = $2 and state = 'running'",
            )
            .bind(scope)
            .bind(token)
            .bind(state)
            .bind(expires_at)
            .execute(&pool)
            .await;
            if let Err(cause) = sealed {
                tracing::error!(%cause, "idempotency store failed to seal a key");
            }
        });
    }
}

/// What a taken row means, at `now`.
fn read(row: &PgRow, fingerprint: Fingerprint, now: OffsetDateTime) -> Result<Begin, StoreError> {
    let held: Vec<u8> = row.try_get("fingerprint").map_err(failed)?;
    if held != fingerprint.0 {
        return Ok(Begin::Mismatch);
    }
    let outcome: String = row.try_get("state").map_err(failed)?;
    let status: Option<i16> = row.try_get("status").map_err(failed)?;
    Ok(match (outcome.as_str(), status) {
        ("done", Some(status)) => Begin::Replay(answer(row, status)?),
        ("done", None) => Begin::Sealed(Sealed::NotStored),
        ("unknown", _) => Begin::Sealed(Sealed::Unknown),
        _ => {
            let leased_until: OffsetDateTime = row.try_get("leased_until").map_err(failed)?;
            if leased_until <= now {
                Begin::Sealed(Sealed::Unknown)
            } else {
                Begin::InProgress
            }
        }
    })
}

/// The stored answer of a row.
fn answer(row: &PgRow, status: i16) -> Result<StoredResponse, StoreError> {
    let status = u16::try_from(status).map_err(failed)?;
    let names: Vec<String> = row.try_get("header_names").map_err(failed)?;
    let values: Vec<Vec<u8>> = row.try_get("header_values").map_err(failed)?;
    let mut headers = HeaderMap::with_capacity(names.len());
    for (name, value) in names.iter().zip(&values) {
        headers.append(
            HeaderName::from_bytes(name.as_bytes()).map_err(failed)?,
            HeaderValue::from_bytes(value).map_err(failed)?,
        );
    }
    let body: Vec<u8> = row.try_get("body").map_err(failed)?;
    Ok(StoredResponse {
        status: StatusCode::from_u16(status).map_err(failed)?,
        headers,
        body: Bytes::from(body),
    })
}

/// The row a key is kept in.
fn scope(key: &Key) -> Vec<u8> {
    let mut hash = Sha256::new();
    for part in [key.caller.id(), key.method.as_str(), &key.path, &key.key] {
        // The length keeps the border between the parts.
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    hash.finalize().to_vec()
}

fn token(claim: &Claim) -> Result<i64, StoreError> {
    i64::try_from(claim.token).map_err(failed)
}

fn one_row(rows: u64) -> Result<(), StoreError> {
    if rows == 1 {
        Ok(())
    } else {
        Err(StoreError("the key is no longer held".to_owned()))
    }
}

/// The driver's message, for the log.
fn failed(cause: impl fmt::Display) -> StoreError {
    StoreError(cause.to_string())
}
