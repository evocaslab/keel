//! `Idempotency-Key`: a repeated request gets the first answer and runs nothing twice (the IETF httpapi draft).
//!
//! The layer order matters. From the outside in: delivery, CSRF, authentication, idempotency, handler. Each `.layer`
//! runs before the ones above it:
//!
//! ```
//! use std::sync::Arc;
//!
//! use axum::body::Body;
//! use axum::extract::Request;
//! use axum::http::{StatusCode, header};
//! use axum::middleware::{Next, from_fn, from_fn_with_state};
//! use axum::response::{IntoResponse, Response};
//! use axum::{Router, routing::post};
//! use keel::clock::SystemClock;
//! use keel::idempotency::{self, Caller, Idempotency, MemoryStore};
//! use keel::{delivery, guard};
//! use tower::ServiceExt;
//!
//! /// Stands for the app's session check: it decides who the caller is.
//! async fn authenticate(mut request: Request, next: Next) -> Response {
//!     let user = request.headers().get("x-test-user").and_then(|user| user.to_str().ok());
//!     let Some(caller) = user.and_then(Caller::new) else {
//!         return StatusCode::UNAUTHORIZED.into_response();
//!     };
//!     request.extensions_mut().insert(caller);
//!     next.run(request).await
//! }
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! // At most 2 000 entries of 16 KiB body and 4 KiB headers: about 40 MB, plus the keys.
//! let store = MemoryStore::new(time::Duration::hours(24), 2_000, Arc::new(SystemClock)).per_caller(50);
//! let keys = Idempotency::new(Arc::new(store)).response_max(16 * 1024).headers_max(4 * 1024);
//! let app = Router::new()
//!     .route("/api/orders", post(|| async { "order 1" }))
//!     // The answer is a secret: it is never stored.
//!     .route("/api/tokens", post(|| async { "token" }).layer(from_fn(delivery::secret)))
//!     .layer(from_fn_with_state(keys.clone(), idempotency::apply))
//!     .layer(from_fn(authenticate))
//!     .layer(from_fn_with_state(guard::CsrfGuard::new(), guard::csrf));
//! let app = delivery::apply(app);
//!
//! let order = || {
//!     Request::post("/api/orders")
//!         .header("sec-fetch-site", "same-origin")
//!         .header("x-test-user", "ann")
//!         .header("idempotency-key", "k1")
//!         .body(Body::empty())
//!         .unwrap()
//! };
//! app.clone().oneshot(order()).await.unwrap();
//! let repeat = app.oneshot(order()).await.unwrap();
//! assert_eq!(repeat.headers()["idempotency-replayed"], "true");
//! assert_eq!(repeat.headers()[header::CACHE_CONTROL], "no-store");
//!
//! // At shutdown, after the server has stopped: wait for work whose caller has left.
//! keel::shutdown::drain(keys.idle(), std::time::Duration::from_secs(10)).await;
//! # }
//! ```
//!
//! The first call with a key runs. For the same [`Caller`], method, path and key:
//!
//! | A repeat | Answer |
//! | --- | --- |
//! | after the first answered | the stored answer, with `Idempotency-Replayed: true` |
//! | with another query or body | 422 `idempotency_key_reused` |
//! | while the first still runs, also when its caller has left | 409 `idempotency_in_progress` |
//! | after an answer that was not stored | 409 `idempotency_not_stored` |
//! | after a panic, a 408, any 5xx but 503, or [`Idempotency::run_max`] | 409 `idempotency_outcome_unknown` |
//! | after a 503, 425 or 429, or an answer that carries [`NothingDone`] | runs again |
//!
//! The work runs in a task of its own, so a caller that leaves, or a time limit outside this layer, does not stop it
//! halfway. A handler that answers 503, 425 or 429 says with it that nothing was done; for any other answer it says so
//! with [`NothingDone`].
//!
//! Never stored, and marked `Idempotency-Stored: false` for the first caller: an answer that sets a cookie, says
//! `Cache-Control: no-store` (so everything under `delivery::secret`), carries [`DoNotStore`], has no known length,
//! or is over a cap. GET, HEAD and OPTIONS, and requests without the header, pass through.
//! `docs/idempotency.md` says when a key is the wrong tool and what [`MemoryStore`] does not protect from.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::{Future, ready};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::body::{Body, Bytes, HttpBody, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use tokio::sync::watch;
use tracing::Instrument as _;

use crate::clock::Clock;
use crate::error::ApiError;

#[cfg(feature = "idempotency-postgres")]
pub mod postgres;

/// The request header that carries the key.
pub const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");

/// Set to `true` on an answer that comes from the store.
pub const IDEMPOTENCY_REPLAYED: HeaderName = HeaderName::from_static("idempotency-replayed");

/// Set to `false` on an answer that was not stored, so a repeat cannot get it again.
pub const IDEMPOTENCY_STORED: HeaderName = HeaderName::from_static("idempotency-stored");

/// The longest accepted key, in bytes.
pub const KEY_MAX: usize = 255;

/// The longest request path accepted with a key, in bytes: the path is part of what is stored.
pub const PATH_MAX: usize = 2048;

/// The default cap of a request body and of a stored answer's body.
pub const DEFAULT_BODY_MAX: usize = 64 * 1024;

/// The default cap of a stored answer's headers: names and values, and 32 bytes for each.
pub const DEFAULT_HEADERS_MAX: usize = 8 * 1024;

/// The default of [`Idempotency::run_max`].
pub const DEFAULT_RUN_MAX: std::time::Duration = std::time::Duration::from_mins(5);

/// The default of [`Idempotency::runs_max`].
pub const DEFAULT_RUNS_MAX: usize = 256;

/// The default of [`MemoryStore::unknown_lifetime`].
pub const DEFAULT_UNKNOWN_LIFETIME: Duration = Duration::HOUR;

/// The longest wait for [`Store::begin`], or [`Idempotency::run_max`] when that is shorter.
pub const BEGIN_MAX: std::time::Duration = std::time::Duration::from_secs(10);

/// Who sends the request: keys of different callers never meet.
///
/// The app's authentication puts it into the request's extensions. A request with a key and no `Caller` is answered
/// 500 and does not run, so a missing authentication layer cannot mix the answers of two people.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Caller(String);

impl Caller {
    /// The sender by an id that no other sender has. `None` for an empty or blank one: a lookup that found nobody
    /// must not end as a caller that everybody shares.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Option<Self> {
        let id = id.into();
        (!id.trim().is_empty()).then_some(Self(id))
    }

    /// The id, for a [`Store`] that keeps it.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.0
    }
}

/// Without the value: it may name a person.
impl fmt::Debug for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Caller(..)")
    }
}

/// What one stored entry is found by.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key {
    /// Who sent it.
    pub caller: Caller,
    /// The request method.
    pub method: Method,
    /// The request path, without the query.
    pub path: String,
    /// The value of `Idempotency-Key`.
    pub key: String,
}

/// Without the caller and the key.
impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("method", &self.method)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// One run's hold on a key. The layer puts it into the request's extensions, so a handler can hand it to a store that
/// commits the key together with the work (see [`Store`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// The key that is held.
    pub key: Key,
    /// A number the store gives to one run only, also when the same key is taken again.
    pub token: u64,
}

/// Marks an answer that must never be stored: as an extension of the response, or through [`do_not_store`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoNotStore;

/// Says that the request changed nothing, as an extension of the response: the key becomes free and a repeat runs.
///
/// For a handler that knows it, such as one whose transaction was rolled back:
/// `(Extension(NothingDone), StatusCode::INTERNAL_SERVER_ERROR)`. Without it a 500 keeps the key, because the work may
/// have been committed before the failure. Set it in the handler, not in the `IntoResponse` of an error type: the type
/// does not know whether the error came after a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NothingDone;

/// Marks every answer of a route as [`DoNotStore`], from inside or outside this layer; for `axum::middleware::from_fn`.
///
/// The route still runs once per key. A repeat gets 409 `idempotency_not_stored`.
pub async fn do_not_store(mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(DoNotStore);
    let mut response = next.run(request).await;
    response.extensions_mut().insert(DoNotStore);
    response
}

/// SHA-256 over the query and the body: a repeat must send the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    fn of(query: Option<&str>, body: &[u8]) -> Self {
        let query = query.unwrap_or_default();
        let mut hash = Sha256::new();
        // The length keeps the border between the two parts.
        hash.update((query.len() as u64).to_be_bytes());
        hash.update(query);
        hash.update(body);
        Self(hash.finalize().into())
    }
}

/// A first answer, kept for repeats.
#[derive(Clone)]
pub struct StoredResponse {
    /// The status.
    pub status: StatusCode,
    /// The headers.
    pub headers: HeaderMap,
    /// The whole body.
    pub body: Bytes,
}

/// Without the headers and the body: they are one person's data.
impl fmt::Debug for StoredResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredResponse")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Why a taken key has no answer to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sealed {
    /// The request was answered, and the answer was not kept.
    NotStored,
    /// The request stopped before it answered, or failed: nobody knows what it did.
    Unknown,
}

/// What [`Store::begin`] found.
#[derive(Debug, Clone)]
pub enum Begin {
    /// The key was free and is now held under this token: run the request.
    Started(u64),
    /// Answered before.
    Replay(StoredResponse),
    /// Taken for good, without an answer.
    Sealed(Sealed),
    /// The first request still runs.
    InProgress,
    /// The key is held for another fingerprint.
    Mismatch,
}

/// The store cannot tell or keep what happened; the text is for the log, never for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoreError {}

/// Where keys and answers live.
///
/// Every write names the [`Claim`] it was given and must change nothing when the key is now held under another token:
/// a run that was given up must not finish or free the run that came after it. Check and write in one statement.
///
/// # A store that outlives its process
///
/// After a crash nothing ends a running key, so it needs a lease. When the lease is over the work may have been
/// done, so the key becomes [`Sealed::Unknown`]; it must not become free.
///
/// A database store can do better, because the work can commit together with the key. The handler takes the
/// [`Claim`] from the request's extensions and, in its own transaction, asks the store (by a method of that store,
/// with the transaction type of its database) to mark the key as done where the token still matches; when no row
/// matches it rolls back. Then:
///
/// - [`complete`](Store::complete) adds the answer to a key that is already done,
/// - [`release`](Store::release) and [`seal`](Store::seal) leave a done key alone, so it never becomes free,
/// - a running key that is not done has done nothing, so it may be taken again when its lease is over, if every route
///   on that store works this way.
///
/// `tests/idempotency_store.rs` in keel's repository is such a store, and `docs/idempotency.md` has its SQL.
pub trait Store: Send + Sync + 'static {
    /// Take `key` when it is free, in one step, so of two calls at once exactly one gets [`Begin::Started`].
    ///
    /// The future is dropped after [`BEGIN_MAX`] and the request is refused. A key that was taken all the same is held
    /// by nobody, so a store that does I/O needs the lease here too.
    fn begin(
        &self,
        key: &Key,
        fingerprint: Fingerprint,
    ) -> impl Future<Output = Result<Begin, StoreError>> + Send;

    /// The run answered; `None` when the answer must not be stored. An error when `claim` no longer holds the key.
    fn complete(
        &self,
        claim: &Claim,
        answer: Option<StoredResponse>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The run says that it did nothing: free the key. Not an error when `claim` no longer holds it.
    fn release(&self, claim: &Claim) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The run ended without [`complete`](Store::complete) or [`release`](Store::release): keep the key taken.
    /// Called from `Drop`, so it must not block; a store that does I/O hands the work off, or leaves it to the lease.
    fn seal(&self, claim: &Claim, why: Sealed);
}

/// A [`Store`] in the memory of one process, bounded by a lifetime and an entry count.
///
/// Room for a new key is made by forgetting an answered one early, the oldest of the caller at their own limit, or in a
/// full store of the caller who holds the most. That ends the protection of the forgotten key: its repeat runs again.
/// A running key and one with an unknown outcome are never forgotten early; when there is nothing else, the new key is
/// refused with 503.
pub struct MemoryStore {
    lifetime: Duration,
    unknown_lifetime: Duration,
    max_entries: usize,
    per_caller: usize,
    clock: Arc<dyn Clock>,
    state: Mutex<Memory>,
}

#[derive(Default)]
struct Memory {
    last_token: u64,
    entries: HashMap<Key, Entry>,
    /// How many entries each caller has; no entry for zero.
    counts: HashMap<Caller, usize>,
    /// Answered keys, oldest first, with the time they are forgotten.
    ended: VecDeque<(OffsetDateTime, Key)>,
    /// The same for keys with an unknown outcome: their lifetime differs, and each queue expires from the front.
    unknown: VecDeque<(OffsetDateTime, Key)>,
}

struct Entry {
    token: u64,
    fingerprint: Fingerprint,
    outcome: Outcome,
}

enum Outcome {
    Running,
    Stored(StoredResponse),
    Sealed(Sealed),
}

impl MemoryStore {
    /// Keeps at most `max_entries` keys, an answered one for `lifetime`, timed by `clock`. One caller gets a tenth of
    /// them, at least one; [`MemoryStore::per_caller`] changes that. A key with an unknown outcome is kept for
    /// [`DEFAULT_UNKNOWN_LIFETIME`], or `lifetime` when that is shorter; [`MemoryStore::unknown_lifetime`] changes that.
    #[must_use]
    pub fn new(lifetime: Duration, max_entries: usize, clock: Arc<dyn Clock>) -> Self {
        Self {
            lifetime,
            unknown_lifetime: DEFAULT_UNKNOWN_LIFETIME.min(lifetime),
            max_entries,
            per_caller: (max_entries / 10).max(1),
            clock,
            state: Mutex::default(),
        }
    }

    /// The most keys one caller holds at a time.
    #[must_use]
    pub fn per_caller(mut self, keys: usize) -> Self {
        self.per_caller = keys;
        self
    }

    /// How long a key with an unknown outcome is kept. Such keys never make room early, so a short time lets a store
    /// that an outage has filled recover.
    ///
    /// It must be longer than clients go on repeating a request: a repeat after it runs again, and the work may
    /// already have been done.
    #[must_use]
    pub fn unknown_lifetime(mut self, lifetime: Duration) -> Self {
        self.unknown_lifetime = lifetime;
        self
    }

    /// [`Store::begin`]: look `key` up and take it when it is free, under one lock.
    fn take(&self, key: &Key, fingerprint: Fingerprint) -> Result<Begin, StoreError> {
        let now = self.clock.now();
        let mut memory = self.lock();
        while memory.ended.front().is_some_and(|(end, _)| *end <= now) {
            memory.forget_ended(0);
        }
        while let Some((_, key)) = memory.unknown.pop_front_if(|(end, _)| *end <= now) {
            memory.forget(&key);
        }
        if let Some(entry) = memory.entries.get(key) {
            return Ok(if entry.fingerprint == fingerprint {
                match &entry.outcome {
                    Outcome::Running => Begin::InProgress,
                    Outcome::Sealed(why) => Begin::Sealed(*why),
                    Outcome::Stored(answer) => Begin::Replay(answer.clone()),
                }
            } else {
                Begin::Mismatch
            });
        }
        let at_limit = memory.count(&key.caller) >= self.per_caller;
        if at_limit || memory.entries.len() >= self.max_entries {
            let Some(index) = memory.evictable(at_limit.then_some(&key.caller)) else {
                return Err(StoreError(
                    "no room for another key: every one runs or has an unknown outcome".to_owned(),
                ));
            };
            memory.forget_ended(index);
        }
        memory.last_token += 1;
        let token = memory.last_token;
        *memory.counts.entry(key.caller.clone()).or_default() += 1;
        memory.entries.insert(
            key.clone(),
            Entry {
                token,
                fingerprint,
                outcome: Outcome::Running,
            },
        );
        Ok(Begin::Started(token))
    }

    /// End the run that `claim` names; `false` when it does not hold the key any more.
    fn end(&self, claim: &Claim, outcome: Outcome) -> bool {
        let is_unknown = matches!(outcome, Outcome::Sealed(Sealed::Unknown));
        let now = self.clock.now();
        let mut memory = self.lock();
        let Some(entry) = memory.running(claim) else {
            return false;
        };
        entry.outcome = outcome;
        let key = claim.key.clone();
        if is_unknown {
            let end = now.saturating_add(self.unknown_lifetime);
            memory.unknown.push_back((end, key));
        } else {
            let end = now.saturating_add(self.lifetime);
            memory.ended.push_back((end, key));
        }
        true
    }

    fn lock(&self) -> MutexGuard<'_, Memory> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Without the keys and answers.
impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("lifetime", &self.lifetime)
            .field("unknown_lifetime", &self.unknown_lifetime)
            .field("max_entries", &self.max_entries)
            .field("per_caller", &self.per_caller)
            .finish_non_exhaustive()
    }
}

impl Memory {
    /// The entry that `claim` holds and that still runs.
    fn running(&mut self, claim: &Claim) -> Option<&mut Entry> {
        self.entries
            .get_mut(&claim.key)
            .filter(|entry| entry.token == claim.token && matches!(entry.outcome, Outcome::Running))
    }

    fn count(&self, caller: &Caller) -> usize {
        self.counts.get(caller).copied().unwrap_or(0)
    }

    /// The oldest answered key of `only`, or of the caller who holds the most among those that have one.
    fn evictable(&self, only: Option<&Caller>) -> Option<usize> {
        self.ended
            .iter()
            .enumerate()
            // Of equals `max_by_key` takes the last, so from the back that is the oldest.
            .rev()
            .filter(|(_, (_, key))| only.is_none_or(|only| *only == key.caller))
            .max_by_key(|(_, (_, key))| self.count(&key.caller))
            .map(|(index, _)| index)
    }

    fn forget_ended(&mut self, index: usize) {
        if let Some((_, key)) = self.ended.remove(index) {
            self.forget(&key);
        }
    }

    fn forget(&mut self, key: &Key) {
        self.entries.remove(key);
        if let Some(count) = self.counts.get_mut(&key.caller) {
            *count -= 1;
            if *count == 0 {
                self.counts.remove(&key.caller);
            }
        }
    }
}

impl Store for MemoryStore {
    fn begin(
        &self,
        key: &Key,
        fingerprint: Fingerprint,
    ) -> impl Future<Output = Result<Begin, StoreError>> + Send {
        ready(self.take(key, fingerprint))
    }

    fn complete(
        &self,
        claim: &Claim,
        answer: Option<StoredResponse>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let outcome = answer.map_or(Outcome::Sealed(Sealed::NotStored), Outcome::Stored);
        ready(if self.end(claim, outcome) {
            Ok(())
        } else {
            Err(StoreError("the key is no longer held".to_owned()))
        })
    }

    fn release(&self, claim: &Claim) -> impl Future<Output = Result<(), StoreError>> + Send {
        let mut memory = self.lock();
        if memory.running(claim).is_some() {
            memory.forget(&claim.key);
        }
        ready(Ok(()))
    }

    fn seal(&self, claim: &Claim, why: Sealed) {
        self.end(claim, Outcome::Sealed(why));
    }
}

/// The configuration of [`apply`]. A clone shares the store and the count that [`Idempotency::idle`] waits for.
pub struct Idempotency<S> {
    store: Arc<S>,
    running: Arc<watch::Sender<usize>>,
    require_key: bool,
    request_max: usize,
    response_max: usize,
    headers_max: usize,
    run_max: std::time::Duration,
    runs_max: usize,
}

impl<S> Clone for Idempotency<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            running: Arc::clone(&self.running),
            ..*self
        }
    }
}

impl<S> fmt::Debug for Idempotency<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Idempotency")
            .field("require_key", &self.require_key)
            .field("request_max", &self.request_max)
            .field("response_max", &self.response_max)
            .field("headers_max", &self.headers_max)
            .field("run_max", &self.run_max)
            .field("runs_max", &self.runs_max)
            .finish_non_exhaustive()
    }
}

impl<S: Store> Idempotency<S> {
    /// An optional key, [`DEFAULT_BODY_MAX`] for both bodies, [`DEFAULT_HEADERS_MAX`], [`DEFAULT_RUN_MAX`] and
    /// [`DEFAULT_RUNS_MAX`].
    #[must_use]
    pub fn new(store: Arc<S>) -> Self {
        Self {
            store,
            running: Arc::new(watch::Sender::new(0)),
            require_key: false,
            request_max: DEFAULT_BODY_MAX,
            response_max: DEFAULT_BODY_MAX,
            headers_max: DEFAULT_HEADERS_MAX,
            run_max: DEFAULT_RUN_MAX,
            runs_max: DEFAULT_RUNS_MAX,
        }
    }

    /// Refuse an unsafe request without a key: 400 `idempotency_key_missing`.
    #[must_use]
    pub fn require_key(mut self) -> Self {
        self.require_key = true;
        self
    }

    /// The largest request body accepted with a key; a longer or endless one is 413 `idempotency_body_too_large`.
    #[must_use]
    pub fn request_max(mut self, bytes: usize) -> Self {
        self.request_max = bytes;
        self
    }

    /// The largest answer body that is stored.
    #[must_use]
    pub fn response_max(mut self, bytes: usize) -> Self {
        self.response_max = bytes;
        self
    }

    /// The largest answer headers that are stored, counted as for [`DEFAULT_HEADERS_MAX`].
    #[must_use]
    pub fn headers_max(mut self, bytes: usize) -> Self {
        self.headers_max = bytes;
        self
    }

    /// The longest a request with a key runs. No limit outside this layer stops the work, so this one does: the
    /// handler is dropped, the caller gets 504 `idempotency_outcome_unknown`, and the key stays taken.
    #[must_use]
    pub fn run_max(mut self, limit: std::time::Duration) -> Self {
        self.run_max = limit;
        self
    }

    /// The most requests with a key at a time, those whose caller has left included; one more is 503
    /// `idempotency_busy` and does not run. A concurrency limit outside this layer stops counting work when its caller
    /// leaves, so this one bounds it.
    #[must_use]
    pub fn runs_max(mut self, requests: usize) -> Self {
        self.runs_max = requests;
        self
    }

    /// Completes when no request with a key runs.
    ///
    /// The server's graceful shutdown waits for connections, not for work whose caller has left. Await this after the
    /// server has stopped, within a limit, and close the database after it.
    pub fn idle(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut running = self.running.subscribe();
        async move {
            // An error means that the last sender is gone, and every run holds one.
            let _ = running.wait_for(|count| *count == 0).await;
        }
    }
}

/// Counts one run for [`Idempotency::idle`] and [`Idempotency::runs_max`].
struct Running(Arc<watch::Sender<usize>>);

impl Running {
    /// `None` when `max` already run.
    fn enter(count: &Arc<watch::Sender<usize>>, max: usize) -> Option<Self> {
        let entered = count.send_if_modified(|count| {
            let free = *count < max;
            if free {
                *count += 1;
            }
            free
        });
        entered.then(|| Self(Arc::clone(count)))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}

fn refusal(status: StatusCode, code: &str, detail: &str) -> Response {
    ApiError::new(status, code, detail).into_response()
}

fn outcome_unknown(status: StatusCode) -> Response {
    refusal(
        status,
        "idempotency_outcome_unknown",
        "the request with this key stopped before it answered and may have been done; read the current state",
    )
}

fn not_stored(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(IDEMPOTENCY_STORED, HeaderValue::from_static("false"));
    response
}

/// A held key. A panic, a time limit and a runtime that shuts down all end in `Drop`, which keeps the key taken.
struct Held<S: Store> {
    store: Arc<S>,
    claim: Claim,
    /// What `Drop` tells the store; `None` when the store knows the end.
    owes: Option<Sealed>,
}

impl<S: Store> Drop for Held<S> {
    fn drop(&mut self) {
        if let Some(why) = self.owes {
            self.store.seal(&self.claim, why);
        }
    }
}

/// The key of the header: the draft's quoted string, or the bare text most clients send.
fn key_of(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let mut values = headers.get_all(IDEMPOTENCY_KEY).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let text = value.to_str().map_err(|_| ())?;
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    let ok = values.next().is_none()
        && (1..=KEY_MAX).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_graphic() || b == b' ');
    if ok {
        Ok(Some(text.to_owned()))
    } else {
        Err(())
    }
}

/// The answer says "nothing was done, try again", so the key must become free.
fn is_undone(response: &Response) -> bool {
    response.extensions().get::<NothingDone>().is_some()
        || matches!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_EARLY | StatusCode::TOO_MANY_REQUESTS
        )
}

/// The work failed or was stopped, perhaps after it committed something. Ask [`is_undone`] first.
fn is_unknown(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT
}

/// May the headers of an answer be kept?
fn may_store(headers: &HeaderMap, max: usize) -> bool {
    let no_store = headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .any(|directive| directive.trim_ascii().eq_ignore_ascii_case(b"no-store"));
    let size: usize = headers
        .iter()
        .map(|(name, value)| name.as_str().len() + value.len() + 32)
        .sum();
    !no_store && !headers.contains_key(header::SET_COOKIE) && size <= max
}

/// The middleware for [`Idempotency`]; see the [module](self) for the answers.
///
/// # Panics
///
/// When the handler panics, with the handler's panic, so a layer that catches panics works as without this one.
pub async fn apply<S: Store>(
    State(config): State<Idempotency<S>>,
    request: Request,
    next: Next,
) -> Response {
    if matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) {
        return next.run(request).await;
    }
    let key = match key_of(request.headers()) {
        Ok(Some(key)) => key,
        Ok(None) if !config.require_key => return next.run(request).await,
        Ok(None) => {
            return refusal(
                StatusCode::BAD_REQUEST,
                "idempotency_key_missing",
                "this request needs an Idempotency-Key header",
            );
        }
        Err(()) => {
            return refusal(
                StatusCode::BAD_REQUEST,
                "idempotency_key_invalid",
                "Idempotency-Key must be one value of 1 to 255 printable ASCII characters",
            );
        }
    };
    let Some(caller) = request.extensions().get::<Caller>().cloned() else {
        return ApiError::internal(&"idempotency: no Caller in the request extensions")
            .into_response();
    };

    let (parts, body) = request.into_parts();
    // The path inside a nested router lacks the prefix, so two routers would share keys.
    let path = parts
        .extensions
        .get::<axum::extract::OriginalUri>()
        .map_or_else(|| parts.uri.path(), |original| original.path())
        .to_owned();
    if path.len() > PATH_MAX {
        return refusal(
            StatusCode::URI_TOO_LONG,
            "idempotency_path_too_long",
            "the path is too long for a request with an Idempotency-Key",
        );
    }
    let Ok(body) = to_bytes(body, config.request_max).await else {
        return refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            "idempotency_body_too_large",
            "the request body is too large for a request with an Idempotency-Key, or could not be read",
        );
    };
    let key = Key {
        caller,
        method: parts.method.clone(),
        path,
        key,
    };
    let fingerprint = Fingerprint::of(parts.uri.query(), &body);
    let request = Request::from_parts(parts, Body::from(body));

    // A task of its own from before the key is taken: a caller that leaves drops this future, not the work.
    let Some(running) = Running::enter(&config.running, config.runs_max) else {
        return refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "idempotency_busy",
            "too many requests with an Idempotency-Key run now; try again later",
        );
    };
    let work = async move {
        // First in, last out: the key is settled before the run counts as over.
        let _running = running;
        answer(&config, key, fingerprint, request, next).await
    };
    match tokio::spawn(work.in_current_span()).await {
        Ok(response) => response,
        Err(stopped) => match stopped.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // The runtime shuts down.
            Err(_) => not_stored(outcome_unknown(StatusCode::INTERNAL_SERVER_ERROR)),
        },
    }
}

/// Take the key and run the request, or say why not.
async fn answer<S: Store>(
    config: &Idempotency<S>,
    key: Key,
    fingerprint: Fingerprint,
    mut request: Request,
    next: Next,
) -> Response {
    let begin = config.store.begin(&key, fingerprint);
    let found = tokio::time::timeout(config.run_max.min(BEGIN_MAX), begin)
        .await
        .unwrap_or_else(|_| Err(StoreError("no answer in time to begin".to_owned())));
    match found {
        Ok(Begin::Started(token)) => {
            let mut held = Held {
                store: Arc::clone(&config.store),
                claim: Claim { key, token },
                owes: Some(Sealed::Unknown),
            };
            request.extensions_mut().insert(held.claim.clone());
            let run = run(config, &mut held, request, next);
            match tokio::time::timeout(config.run_max, run).await {
                Ok(response) => response,
                Err(_) => not_stored(outcome_unknown(StatusCode::GATEWAY_TIMEOUT)),
            }
        }
        Ok(Begin::Replay(answer)) => replay(answer),
        Ok(Begin::Sealed(Sealed::NotStored)) => refusal(
            StatusCode::CONFLICT,
            "idempotency_not_stored",
            "this request was answered, but its answer was not stored; read the current state",
        ),
        Ok(Begin::Sealed(Sealed::Unknown)) => outcome_unknown(StatusCode::CONFLICT),
        Ok(Begin::InProgress) => refusal(
            StatusCode::CONFLICT,
            "idempotency_in_progress",
            "the first request with this key still runs",
        ),
        Ok(Begin::Mismatch) => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "idempotency_key_reused",
            "this Idempotency-Key was used for another request",
        ),
        Err(cause) => {
            tracing::error!(%cause, "idempotency store failed; the request did not run");
            refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "idempotency_unavailable",
                "try again later",
            )
        }
    }
}

/// Run the first request and keep its answer.
async fn run<S: Store>(
    config: &Idempotency<S>,
    held: &mut Held<S>,
    request: Request,
    next: Next,
) -> Response {
    let marked = request.extensions().get::<DoNotStore>().is_some();
    let response = next.run(request).await;
    if is_undone(&response) {
        match held.store.release(&held.claim).await {
            Ok(()) => held.owes = None,
            Err(cause) => tracing::error!(%cause, "idempotency store failed to free a key"),
        }
        return response;
    }
    if is_unknown(response.status()) {
        return not_stored(response);
    }
    // The handler answered: whatever fails now, only the answer is lost.
    held.owes = Some(Sealed::NotStored);
    let (parts, body) = response.into_parts();
    let storable = !marked
        && parts.extensions.get::<DoNotStore>().is_none()
        && may_store(&parts.headers, config.headers_max)
        && body.size_hint().exact().is_some_and(|size| {
            usize::try_from(size).is_ok_and(|size| size <= config.response_max)
        });
    let (answer, body) = if storable {
        match to_bytes(body, config.response_max).await {
            Ok(bytes) => {
                let answer = StoredResponse {
                    status: parts.status,
                    headers: parts.headers.clone(),
                    // A copy, so a small slice does not keep a large buffer of the handler alive.
                    body: Bytes::copy_from_slice(&bytes),
                };
                (Some(answer), Body::from(bytes))
            }
            Err(cause) => return not_stored(ApiError::internal(&cause).into_response()),
        }
    } else {
        (None, body)
    };
    let mut stored = answer.is_some();
    match held.store.complete(&held.claim, answer).await {
        Ok(()) => held.owes = None,
        Err(cause) => {
            tracing::error!(%cause, "idempotency store failed to keep a result");
            stored = false;
        }
    }
    let response = Response::from_parts(parts, body);
    if stored {
        response
    } else {
        not_stored(response)
    }
}

fn replay(answer: StoredResponse) -> Response {
    let mut response = Response::new(Body::from(answer.body));
    *response.status_mut() = answer.status;
    *response.headers_mut() = answer.headers;
    response
        .headers_mut()
        .insert(IDEMPOTENCY_REPLAYED, HeaderValue::from_static("true"));
    response
}

/// Send `request()` to `app` twice and fail when the second call has a second effect.
///
/// `effects` reads what the request changes (a row count, a list of sent messages). The request must carry an
/// `Idempotency-Key` and a [`Caller`] (or pass the app's authentication).
///
/// # Panics
///
/// When the first answer is not a success or changes nothing (the test would prove nothing), when the second call
/// changes `effects`, or when its answer differs from the first.
pub async fn assert_twice_is_once<T, F, Fut>(
    app: axum::Router,
    request: impl Fn() -> Request,
    effects: F,
) where
    T: PartialEq + fmt::Debug,
    F: Fn() -> Fut,
    Fut: Future<Output = T>,
{
    use tower::ServiceExt as _;

    let send = async || {
        let Ok(response) = app.clone().oneshot(request()).await;
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .map_err(|cause| cause.to_string());
        (status, body)
    };
    let before = effects().await;
    let first = send().await;
    let after_first = effects().await;
    assert!(first.0.is_success(), "the first call failed: {}", first.0);
    assert!(first.1.is_ok(), "the first answer broke: {:?}", first.1);
    assert_ne!(before, after_first, "the first call had no effect");
    let second = send().await;
    assert_eq!(
        after_first,
        effects().await,
        "the second call had a second effect"
    );
    assert_eq!(first, second, "the second call got another answer");
}
