//! `Idempotency-Key`: a repeated request gets the first answer and runs nothing twice (the IETF httpapi draft).
//!
//! ```ignore
//! let store = Arc::new(MemoryStore::new(time::Duration::hours(24), 10_000, Arc::new(SystemClock)));
//! let app = Router::new()
//!     .route("/api/orders", post(create_order))
//!     .layer(from_fn_with_state(Idempotency::new(store), idempotency::apply))
//!     // Added after, so it runs before: it puts a `Caller` into the request.
//!     .layer(from_fn(authenticate));
//! ```
//!
//! The first call with a key runs. For the same [`Caller`], method, path and key:
//!
//! | A repeat | Answer |
//! | --- | --- |
//! | after the first answered | the stored answer, with `Idempotency-Replayed: true` |
//! | with another query or body | 422 `idempotency_key_reused` |
//! | while the first still runs | 409 `idempotency_in_progress` |
//! | after an answer that was not stored | 409 `idempotency_not_stored` |
//! | after a 5xx, 408, 425, 429, a panic or a dropped connection, all from the handler | runs again |
//!
//! Once the handler has answered, the key stays taken: when the answer is lost after that (its body fails, or the
//! caller goes away while it is read or stored), a repeat gets 409 `idempotency_not_stored`.
//!
//! An answer that sets a cookie, has no known length or is over the cap is never stored; the first caller sees
//! `Idempotency-Stored: false` on it. GET, HEAD and OPTIONS, and requests without the header, pass through.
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

use crate::clock::Clock;
use crate::error::ApiError;

/// The request header that carries the key.
pub const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");

/// Set to `true` on an answer that comes from the store.
pub const IDEMPOTENCY_REPLAYED: HeaderName = HeaderName::from_static("idempotency-replayed");

/// Set to `false` on an answer that was not stored, so a repeat cannot get it again.
pub const IDEMPOTENCY_STORED: HeaderName = HeaderName::from_static("idempotency-stored");

/// The longest accepted key, in bytes.
pub const KEY_MAX: usize = 255;

/// The default cap of a request body and of a stored answer's body.
pub const DEFAULT_BODY_MAX: usize = 64 * 1024;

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
#[derive(Debug, Clone)]
pub struct StoredResponse {
    /// The status.
    pub status: StatusCode,
    /// The headers.
    pub headers: HeaderMap,
    /// The whole body.
    pub body: Bytes,
}

/// What [`Store::begin`] found.
#[derive(Debug, Clone)]
pub enum Begin {
    /// The key was free and is now held: run the request.
    Started,
    /// Answered before.
    Replay(StoredResponse),
    /// Answered before, but the answer was not stored.
    NotStored,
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
/// A store that outlives its process must also let a running key expire: after a crash nothing releases it.
pub trait Store: Send + Sync + 'static {
    /// Take `key` when it is free, in one step, so of two calls at once exactly one gets [`Begin::Started`].
    fn begin(
        &self,
        key: &Key,
        fingerprint: Fingerprint,
    ) -> impl Future<Output = Result<Begin, StoreError>> + Send;

    /// The request that holds `key` answered; `None` when the answer must not be stored.
    fn complete(
        &self,
        key: &Key,
        answer: Option<StoredResponse>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The request that holds `key` failed: free it. Called from `Drop`, so it must not block; a store that does I/O
    /// hands the work off.
    fn release(&self, key: &Key);

    /// The request that holds `key` answered, but the answer was lost: keep the key as answered and not stored.
    /// Called from `Drop`, like [`Store::release`], so it must not block. Does nothing for an answered key.
    fn seal(&self, key: &Key);
}

/// A [`Store`] in the memory of one process, bounded by a lifetime and an entry count.
///
/// When full, the oldest answered key is forgotten early. When every entry still runs, new keys are refused.
pub struct MemoryStore {
    lifetime: Duration,
    max_entries: usize,
    clock: Arc<dyn Clock>,
    state: Mutex<Memory>,
}

#[derive(Default)]
struct Memory {
    entries: HashMap<Key, Entry>,
    /// Answered keys, oldest first, with the time they are forgotten.
    answered: VecDeque<(OffsetDateTime, Key)>,
}

struct Entry {
    fingerprint: Fingerprint,
    outcome: Outcome,
}

enum Outcome {
    Running,
    Stored(StoredResponse),
    NotStored,
}

impl MemoryStore {
    /// Keeps at most `max_entries` keys, an answered one for `lifetime`, timed by `clock`.
    #[must_use]
    pub fn new(lifetime: Duration, max_entries: usize, clock: Arc<dyn Clock>) -> Self {
        Self {
            lifetime,
            max_entries,
            clock,
            state: Mutex::default(),
        }
    }

    /// [`Store::begin`]: look `key` up and take it when it is free, under one lock.
    fn take(&self, key: &Key, fingerprint: Fingerprint) -> Result<Begin, StoreError> {
        let now = self.clock.now();
        let mut memory = self.lock();
        while memory.answered.front().is_some_and(|(end, _)| *end <= now) {
            memory.forget_oldest();
        }
        if let Some(entry) = memory.entries.get(key) {
            return Ok(if entry.fingerprint == fingerprint {
                match &entry.outcome {
                    Outcome::Running => Begin::InProgress,
                    Outcome::NotStored => Begin::NotStored,
                    Outcome::Stored(answer) => Begin::Replay(answer.clone()),
                }
            } else {
                Begin::Mismatch
            });
        }
        if memory.entries.len() >= self.max_entries && !memory.forget_oldest() {
            return Err(StoreError("idempotency store is full".to_owned()));
        }
        memory.entries.insert(
            key.clone(),
            Entry {
                fingerprint,
                outcome: Outcome::Running,
            },
        );
        Ok(Begin::Started)
    }

    /// Mark a running `key` as answered; an answered one is left alone.
    fn answer(&self, key: &Key, answer: Option<StoredResponse>) {
        let end = self.clock.now().saturating_add(self.lifetime);
        let mut memory = self.lock();
        if let Some(entry) = memory.entries.get_mut(key)
            && matches!(entry.outcome, Outcome::Running)
        {
            entry.outcome = answer.map_or(Outcome::NotStored, Outcome::Stored);
            memory.answered.push_back((end, key.clone()));
        }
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
            .field("max_entries", &self.max_entries)
            .finish_non_exhaustive()
    }
}

impl Memory {
    fn forget_oldest(&mut self) -> bool {
        let Some((_, key)) = self.answered.pop_front() else {
            return false;
        };
        self.entries.remove(&key);
        true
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
        key: &Key,
        answer: Option<StoredResponse>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        self.answer(key, answer);
        ready(Ok(()))
    }

    fn seal(&self, key: &Key) {
        self.answer(key, None);
    }

    fn release(&self, key: &Key) {
        let mut memory = self.lock();
        if memory
            .entries
            .get(key)
            .is_some_and(|entry| matches!(entry.outcome, Outcome::Running))
        {
            memory.entries.remove(key);
        }
    }
}

/// The configuration of [`apply`].
pub struct Idempotency<S> {
    store: Arc<S>,
    require_key: bool,
    request_max: usize,
    response_max: usize,
}

impl<S> Clone for Idempotency<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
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
            .finish_non_exhaustive()
    }
}

impl<S: Store> Idempotency<S> {
    /// An optional key, and [`DEFAULT_BODY_MAX`] for both bodies.
    #[must_use]
    pub fn new(store: Arc<S>) -> Self {
        Self {
            store,
            require_key: false,
            request_max: DEFAULT_BODY_MAX,
            response_max: DEFAULT_BODY_MAX,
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
}

fn refusal(status: StatusCode, code: &str, detail: &str) -> Response {
    ApiError::new(status, code, detail).into_response()
}

/// What `Drop` owes the store: an error answer, a panic and a dropped future all pass through it.
#[derive(Clone, Copy)]
enum Owes {
    /// The handler has not answered: free the key.
    Release,
    /// The handler answered, so the effect may exist: keep the key.
    Seal,
    /// The store has the answer.
    Nothing,
}

struct Held<'a, S: Store> {
    store: &'a S,
    key: &'a Key,
    owes: Owes,
}

impl<S: Store> Drop for Held<'_, S> {
    fn drop(&mut self) {
        match self.owes {
            Owes::Release => self.store.release(self.key),
            Owes::Seal => self.store.seal(self.key),
            Owes::Nothing => {}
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

/// A failure that says "try again", so the key must stay free.
fn is_retryable(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_EARLY | StatusCode::TOO_MANY_REQUESTS
        )
}

/// The middleware for [`Idempotency`]; see the [module](self) for the answers.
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
        // The path inside a nested router lacks the prefix, so two routers would share keys.
        path: parts
            .extensions
            .get::<axum::extract::OriginalUri>()
            .map_or_else(|| parts.uri.path(), |original| original.path())
            .to_owned(),
        key,
    };
    let fingerprint = Fingerprint::of(parts.uri.query(), &body);
    match config.store.begin(&key, fingerprint).await {
        Ok(Begin::Started) => {
            let request = Request::from_parts(parts, Body::from(body));
            run(&config, &key, request, next).await
        }
        Ok(Begin::Replay(answer)) => replay(answer),
        Ok(Begin::NotStored) => refusal(
            StatusCode::CONFLICT,
            "idempotency_not_stored",
            "this request was done, but its answer was not stored",
        ),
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
    key: &Key,
    request: Request,
    next: Next,
) -> Response {
    let mut held = Held {
        store: config.store.as_ref(),
        key,
        owes: Owes::Release,
    };
    let response = next.run(request).await;
    if is_retryable(response.status()) {
        return response;
    }
    // From here the effect has happened: whatever fails now, the key stays taken.
    held.owes = Owes::Seal;
    let (mut parts, body) = response.into_parts();
    let storable = !parts.headers.contains_key(header::SET_COOKIE)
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
            // `held` seals the key: the effect may exist, only its answer is broken.
            Err(cause) => {
                let mut response = ApiError::internal(&cause).into_response();
                response
                    .headers_mut()
                    .insert(IDEMPOTENCY_STORED, HeaderValue::from_static("false"));
                return response;
            }
        }
    } else {
        (None, body)
    };
    let mut stored = answer.is_some();
    match config.store.complete(key, answer).await {
        Ok(()) => held.owes = Owes::Nothing,
        Err(cause) => {
            tracing::error!(%cause, "idempotency store failed to keep a result");
            stored = false;
        }
    }
    if !stored {
        parts
            .headers
            .insert(IDEMPOTENCY_STORED, HeaderValue::from_static("false"));
    }
    Response::from_parts(parts, body)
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
