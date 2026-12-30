//! A test helper that checks, by behaviour, that a service's layer stack holds the web-service baseline.
//!
//! [`Baseline`] adds its own probe routes (a panicking handler, a POST that reads its body, a handler that never
//! answers) under `/_keel_baseline/`, puts the service's **real** layer stack around them and sends requests:
//!
//! - a panic answers 500 with the [`crate::error`] body, without the panic message and without dropping the connection;
//! - a body one byte over the stated limit answers 413;
//! - a handler that never answers is cut off within the stated timeout, with 408, 503 or 504;
//! - every answer, an unknown path included, carries `x-request-id`.
//!
//! It runs on tokio's paused clock, so nothing really waits: call it from `#[tokio::test(start_paused = true)]`.
//! Because time is paused, a layer of the stack that waits for real I/O (a database lookup) can be cut off at once;
//! give such a layer a test state that needs none. Meant for `[dev-dependencies]`:
//!
//! ```
//! use std::time::Duration;
//! use axum::Router;
//! use axum::extract::DefaultBodyLimit;
//! use keel::baseline::Baseline;
//!
//! // The function `main` also calls: the single place where the service adds its layers.
//! fn layers(router: Router) -> Router {
//!     router.layer(DefaultBodyLimit::max(64 * 1024))
//!     // .. catch_panic, timeout, request id
//! }
//!
//! async fn the_stack_holds_the_baseline() {
//!     Baseline::new(64 * 1024, Duration::from_secs(30)).assert(layers).await;
//! }
//! ```

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::routing::{get, post};
use tower::ServiceExt as _;

use crate::error::ErrorBody;

const PANIC_PATH: &str = "/_keel_baseline/panic";
const BODY_PATH: &str = "/_keel_baseline/body";
const SLOW_PATH: &str = "/_keel_baseline/slow";
const UNKNOWN_PATH: &str = "/_keel_baseline/unknown";
/// The panic message of the probe: it must not reach the client.
const PANIC_MARKER: &str = "keel-baseline-probe-panic";
/// How much later than the stated timeout the cut-off may come.
const SLACK: Duration = Duration::from_millis(100);
/// The longest answer body that is read.
const ANSWER_MAX: usize = 64 * 1024;

/// What a [`Violation`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rule {
    /// The probes could not be run: a body within the limit was not accepted. No other rule was checked.
    Probe,
    /// A panic answers 500 with the JSON error body.
    Panic,
    /// A body over the limit answers 413.
    BodyLimit,
    /// A slow handler is cut off within the timeout.
    Timeout,
    /// Every answer carries `x-request-id`.
    RequestId,
}

/// One rule the stack does not hold, with what was seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The rule.
    pub rule: Rule,
    /// What was seen.
    pub detail: String,
}

impl Violation {
    fn new(rule: Rule, detail: impl Into<String>) -> Self {
        Self {
            rule,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.rule, self.detail)
    }
}

/// The limits a service states, and the headers its stack needs to let a request through.
#[derive(Debug, Clone)]
pub struct Baseline {
    max_body: usize,
    timeout: Duration,
    headers: HeaderMap,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

/// Why a probe got no answer.
enum Lost {
    Panicked,
    Hung,
}

impl Baseline {
    /// The stated limits: the largest request body in bytes and the time a handler has to answer.
    ///
    /// Without any body-limit layer axum's extractors still stop at 2 MB, so a stated limit of exactly that size
    /// cannot tell whether the service set it.
    #[must_use]
    pub fn new(max_body: usize, timeout: Duration) -> Self {
        Self {
            max_body,
            timeout,
            headers: HeaderMap::new(),
        }
    }

    /// Send this header with every probe, for a stack that refuses a request without it (`Host`, `Origin`, a token).
    #[must_use]
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Run the probes through `stack` and panic when a rule does not hold, naming every one.
    ///
    /// # Panics
    ///
    /// When [`Baseline::violations`] finds anything, or the tokio clock is not paused.
    pub async fn assert<F>(&self, stack: F)
    where
        F: FnOnce(Router) -> Router,
    {
        let violations = self.violations(stack).await;
        assert!(
            violations.is_empty(),
            "the layer stack does not hold the baseline:\n{}",
            violations
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// Run the probes through `stack` and return the rules that do not hold; empty when all do.
    ///
    /// `stack` gets a router that holds only the probe routes and returns it with the service's layers around it. A
    /// service with state applies them in a generic `fn layers<S>(Router<S>) -> Router<S>` and passes `layers`.
    ///
    /// # Panics
    ///
    /// When the tokio clock is not paused: without that the timeout probe would really wait.
    pub async fn violations<F>(&self, stack: F) -> Vec<Violation>
    where
        F: FnOnce(Router) -> Router,
    {
        require_paused_clock().await;
        let entered = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&entered);
        let probes = Router::new()
            .route(PANIC_PATH, get(panicking))
            .route(
                BODY_PATH,
                post(|body: Bytes| async move { body.len().to_string() }),
            )
            .route(
                SLOW_PATH,
                get(move || async move {
                    seen.store(true, Ordering::Relaxed);
                    std::future::pending::<StatusCode>().await
                }),
            );
        let app = stack(probes);

        let mut found = Vec::new();
        let mut without_id = Vec::new();
        let mut note_id = |name: &'static str, answer: &Answer| {
            if !answer.headers.contains_key("x-request-id") {
                without_id.push(format!("{name} ({})", answer.status));
            }
        };

        match self
            .send(&app, Method::POST, BODY_PATH, self.max_body)
            .await
        {
            Ok(answer) if answer.status == StatusCode::OK => note_id("accepted body", &answer),
            other => {
                return vec![Violation::new(
                    Rule::Probe,
                    format!(
                        "a body of exactly {} bytes {}, expected 200: the stack's limit is lower than stated, or a \
                         layer refuses the probe (add what it needs with `Baseline::header`)",
                        self.max_body,
                        describe(&other)
                    ),
                )];
            }
        }

        match self.send(&app, Method::GET, PANIC_PATH, 0).await {
            Ok(answer) => {
                note_id("panic", &answer);
                if let Some(problem) = panic_problem(&answer) {
                    found.push(Violation::new(Rule::Panic, problem));
                }
            }
            lost @ Err(_) => found.push(Violation::new(
                Rule::Panic,
                format!("the panicking handler {}", describe(&lost)),
            )),
        }

        let over = self.max_body.saturating_add(1);
        match self.send(&app, Method::POST, BODY_PATH, over).await {
            Ok(answer) => {
                note_id("oversized body", &answer);
                if answer.status != StatusCode::PAYLOAD_TOO_LARGE {
                    found.push(Violation::new(
                        Rule::BodyLimit,
                        format!("a body of {over} bytes answered {}, not 413", answer.status),
                    ));
                }
            }
            lost @ Err(_) => found.push(Violation::new(
                Rule::BodyLimit,
                format!("a body of {over} bytes {}", describe(&lost)),
            )),
        }

        match self.send(&app, Method::GET, SLOW_PATH, 0).await {
            Ok(answer) => {
                note_id("slow handler", &answer);
                let cut_off = matches!(
                    answer.status,
                    StatusCode::REQUEST_TIMEOUT
                        | StatusCode::SERVICE_UNAVAILABLE
                        | StatusCode::GATEWAY_TIMEOUT
                );
                if !cut_off || !entered.load(Ordering::Relaxed) {
                    found.push(Violation::new(
                        Rule::Timeout,
                        format!(
                            "the slow handler was not run and cut off: the answer was {}",
                            answer.status
                        ),
                    ));
                }
            }
            lost @ Err(_) => found.push(Violation::new(
                Rule::Timeout,
                format!(
                    "the slow handler {} within {:?}",
                    describe(&lost),
                    self.timeout
                ),
            )),
        }

        if let Ok(answer) = self.send(&app, Method::GET, UNKNOWN_PATH, 0).await {
            note_id("unknown path", &answer);
        }
        if !without_id.is_empty() {
            found.push(Violation::new(
                Rule::RequestId,
                format!("no x-request-id on: {}", without_id.join(", ")),
            ));
        }
        found
    }

    /// One request with `length` body bytes, in its own task so that a panic that gets through is seen.
    async fn send(
        &self,
        app: &Router,
        method: Method,
        path: &str,
        length: usize,
    ) -> Result<Answer, Lost> {
        let mut request = Request::new(Body::from(vec![b'a'; length]));
        *request.method_mut() = method;
        *request.uri_mut() = path.parse().unwrap_or_default();
        request.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        request.headers_mut().extend(self.headers.clone());
        let app = app.clone();
        let mut task = tokio::spawn(async move {
            let response = match app.oneshot(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
            let (parts, body) = response.into_parts();
            Answer {
                status: parts.status,
                headers: parts.headers,
                body: axum::body::to_bytes(body, ANSWER_MAX)
                    .await
                    .unwrap_or_default(),
            }
        });
        let Ok(joined) = tokio::time::timeout(self.timeout.saturating_add(SLACK), &mut task).await
        else {
            task.abort();
            return Err(Lost::Hung);
        };
        joined.map_err(|_| Lost::Panicked)
    }
}

async fn panicking() -> StatusCode {
    panic!("{PANIC_MARKER}")
}

/// A paused clock jumps over a sleep; a running one takes it, which is how the two are told apart.
async fn require_paused_clock() {
    let real = std::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        real.elapsed() < Duration::from_millis(500),
        "the baseline probes need a paused clock: use #[tokio::test(start_paused = true)]"
    );
}

fn describe(outcome: &Result<Answer, Lost>) -> String {
    match outcome {
        Ok(answer) => format!("answered {}", answer.status),
        Err(Lost::Panicked) => {
            "panicked through the stack: the connection would be dropped".to_owned()
        }
        Err(Lost::Hung) => "got no answer".to_owned(),
    }
}

fn panic_problem(answer: &Answer) -> Option<String> {
    if answer.status != StatusCode::INTERNAL_SERVER_ERROR {
        return Some(format!("a panic answered {}, not 500", answer.status));
    }
    if String::from_utf8_lossy(&answer.body).contains(PANIC_MARKER) {
        return Some("the 500 body shows the panic message".to_owned());
    }
    match serde_json::from_slice::<ErrorBody>(&answer.body) {
        Ok(body) if !body.code.is_empty() => None,
        _ => Some("the 500 body is not the JSON error body {code, detail}".to_owned()),
    }
}
