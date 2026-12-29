//! Overload protection: a maximum of requests in progress and a request timeout, refusing at once.
//!
//! Over the limit a request is answered 503 `overloaded` with `Retry-After`, in the [`crate::error`] body; nothing
//! waits in a queue. A response keeps its place until its body ends or is dropped, so an open stream counts. Named
//! paths are exempt (liveness, readiness), so a busy service is not restarted. When to use it and its limits:
//! `docs/overload.md`.

use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use http_body::{Frame, SizeHint};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout};

use crate::error::ApiError;

/// At most one warning about refused requests in this long.
const LOG_EVERY: Duration = Duration::from_secs(60);

/// Why the layer answered instead of the handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// Every place was taken; the handler did not run.
    Full,
    /// The handler did not start its answer within the request timeout and was cancelled.
    TimedOut,
}

/// The default answer: keel's error body, `overloaded` or `request_timeout`.
fn error_body(refusal: Refusal) -> Response {
    let (code, detail) = match refusal {
        Refusal::Full => ("overloaded", "the service is busy, retry later"),
        Refusal::TimedOut => ("request_timeout", "the request took too long"),
    };
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, code, detail).into_response()
}

/// The limit of one router. Clones share the places and the counts.
#[derive(Debug, Clone)]
pub struct Overload {
    answer: fn(Refusal) -> Response,
    places: Arc<Semaphore>,
    max_in_flight: usize,
    request_timeout: Duration,
    retry_after_secs: u64,
    exempt: Vec<String>,
    refused: Arc<AtomicU64>,
    logged: Arc<Mutex<Option<Instant>>>,
}

impl Overload {
    /// At most `max_in_flight` requests in progress, each with `request_timeout` to start its answer.
    ///
    /// Both numbers belong to the service: take the limit from a load measurement, and keep the database pool wait
    /// shorter than the timeout. A limit above [`Semaphore::MAX_PERMITS`] is that maximum.
    #[must_use]
    pub fn new(max_in_flight: NonZeroUsize, request_timeout: Duration) -> Self {
        let max_in_flight = max_in_flight.get().min(Semaphore::MAX_PERMITS);
        Self {
            answer: error_body,
            places: Arc::new(Semaphore::new(max_in_flight)),
            max_in_flight,
            request_timeout,
            retry_after_secs: 1,
            exempt: Vec::new(),
            refused: Arc::new(AtomicU64::new(0)),
            logged: Arc::new(Mutex::new(None)),
        }
    }

    /// The `Retry-After` of a refused or timed out request, in seconds (default 1).
    #[must_use]
    pub fn retry_after(mut self, secs: u64) -> Self {
        self.retry_after_secs = secs;
        self
    }

    /// Answer a refusal in the service's own error format; the layer still sets `Retry-After`.
    #[must_use]
    pub fn answer_with(mut self, answer: fn(Refusal) -> Response) -> Self {
        self.answer = answer;
        self
    }

    /// Never limit nor time out requests to exactly this path (`/health/live`).
    #[must_use]
    pub fn exempt(mut self, path: impl Into<String>) -> Self {
        self.exempt.push(path.into());
        self
    }

    /// How many requests were refused for lack of a place since the start: the value of a metric.
    #[must_use]
    pub fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    /// How many places are taken now.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.max_in_flight
            .saturating_sub(self.places.available_permits())
    }

    fn unavailable(&self, refusal: Refusal) -> Response {
        let mut response = (self.answer)(refusal);
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from(self.retry_after_secs),
        );
        response
    }

    fn refuse(&self) -> Response {
        let total = self.refused.fetch_add(1, Ordering::Relaxed) + 1;
        let now = Instant::now();
        let mut logged = self.logged.lock().unwrap_or_else(PoisonError::into_inner);
        if logged.is_none_or(|last| now.duration_since(last) >= LOG_EVERY) {
            *logged = Some(now);
            tracing::warn!(
                refused_total = total,
                max_in_flight = self.max_in_flight,
                "overloaded: requests refused"
            );
        }
        self.unavailable(Refusal::Full)
    }
}

/// Put the limit around every route and the fallback of `router`.
///
/// Call it on the outermost router, after the routes are added: exempt paths are compared with the path this router
/// sees. A part with its own limit (long-lived streams) gets its own router and [`Overload`], merged afterwards.
pub fn apply<S>(router: Router<S>, overload: &Overload) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router.layer(from_fn_with_state(overload.clone(), limit))
}

async fn limit(State(overload): State<Overload>, request: Request, next: Next) -> Response {
    if overload
        .exempt
        .iter()
        .any(|path| path == request.uri().path())
    {
        return next.run(request).await;
    }
    let Ok(place) = Arc::clone(&overload.places).try_acquire_owned() else {
        return overload.refuse();
    };
    let Ok(response) = timeout(overload.request_timeout, next.run(request)).await else {
        return overload.unavailable(Refusal::TimedOut);
    };
    response.map(|body| {
        if body.is_end_stream() {
            body
        } else {
            Body::new(Held {
                body,
                _place: place,
            })
        }
    })
}

/// A response body that keeps its place until it is dropped, which the server does when it has ended.
struct Held {
    body: Body,
    _place: OwnedSemaphorePermit,
}

impl HttpBody for Held {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
