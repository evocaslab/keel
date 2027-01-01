//! The baseline helper passes on a complete layer stack and names the rule when one layer is missing.

use std::any::Any;
use std::num::NonZeroUsize;
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use keel::baseline::{Baseline, Rule};
use keel::catch_panic;
use keel::overload::{self, Overload};
use keel::telemetry;
use tower_http::catch_panic::CatchPanicLayer;

const MAX_BODY: usize = 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Without {
    Nothing,
    CatchPanic,
    BodyLimit,
    Timeout,
    RequestId,
}

async fn request_id(request: Request, next: Next) -> Response {
    let given = request.headers().get("x-request-id");
    let id = telemetry::request_id(given.and_then(|value| value.to_str().ok()));
    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}

fn stack(without: Without) -> impl FnOnce(Router) -> Router {
    move |mut router| {
        if without != Without::CatchPanic {
            router = catch_panic::apply(router);
        }
        if without != Without::BodyLimit {
            router = router.layer(DefaultBodyLimit::max(MAX_BODY));
        }
        if without != Without::Timeout {
            let limit = Overload::new(NonZeroUsize::MIN, TIMEOUT);
            router = overload::apply(router, &limit);
        }
        if without != Without::RequestId {
            router = router.layer(from_fn(request_id));
        }
        router
    }
}

async fn rules(without: Without) -> Vec<Rule> {
    let found = Baseline::new(MAX_BODY, TIMEOUT)
        .violations(stack(without))
        .await;
    found.into_iter().map(|violation| violation.rule).collect()
}

#[tokio::test(start_paused = true)]
async fn a_complete_stack_passes() {
    Baseline::new(MAX_BODY, TIMEOUT)
        .assert(stack(Without::Nothing))
        .await;
}

#[tokio::test(start_paused = true)]
async fn each_missing_layer_is_named() {
    assert_eq!(rules(Without::CatchPanic).await, [Rule::Panic]);
    assert_eq!(rules(Without::BodyLimit).await, [Rule::BodyLimit]);
    assert_eq!(rules(Without::Timeout).await, [Rule::Timeout]);
    assert_eq!(rules(Without::RequestId).await, [Rule::RequestId]);
}

/// What a panic layer answers with.
type PanicAnswer = fn(Box<dyn Any + Send>) -> Response;

/// A panic layer that puts the panic message in its answer.
fn leaking(cause: Box<dyn Any + Send>) -> Response {
    let message = match cause.downcast::<String>() {
        Ok(text) => *text,
        Err(other) => other
            .downcast::<&str>()
            .map_or_else(|_| String::new(), |text| (*text).to_owned()),
    };
    (StatusCode::INTERNAL_SERVER_ERROR, message).into_response()
}

#[tokio::test(start_paused = true)]
async fn a_panic_layer_with_the_wrong_answer_fails_the_panic_rule() {
    let cases: [(PanicAnswer, &str); 3] = [
        (leaking, "shows the panic message"),
        (
            |_| (StatusCode::INTERNAL_SERVER_ERROR, "oops").into_response(),
            "not the JSON error body",
        ),
        (|_| StatusCode::OK.into_response(), "not 500"),
    ];
    for (answer, expected) in cases {
        let found = Baseline::new(MAX_BODY, TIMEOUT)
            .violations(|router| {
                stack(Without::CatchPanic)(router.layer(CatchPanicLayer::custom(answer)))
            })
            .await;
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].rule, Rule::Panic);
        assert!(found[0].detail.contains(expected), "{found:?}");
    }
}

#[tokio::test(start_paused = true)]
#[should_panic(expected = "Timeout: the slow handler got no answer")]
async fn assert_fails_on_a_missing_layer() {
    Baseline::new(MAX_BODY, TIMEOUT)
        .assert(stack(Without::Timeout))
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_timeout_longer_than_stated_fails() {
    let found = Baseline::new(MAX_BODY, TIMEOUT / 2)
        .violations(stack(Without::Nothing))
        .await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].rule, Rule::Timeout);
}

#[tokio::test(start_paused = true)]
async fn a_body_limit_lower_than_stated_is_a_probe_failure() {
    let found = Baseline::new(MAX_BODY * 2, TIMEOUT)
        .violations(stack(Without::Nothing))
        .await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].rule, Rule::Probe);
}

/// A layer like a `Host` or token check: the probes pass it with [`Baseline::header`].
async fn require_key(request: Request, next: Next) -> Result<Response, StatusCode> {
    if request.headers().contains_key("x-key") {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

#[tokio::test(start_paused = true)]
async fn a_guarded_stack_passes_with_its_header() {
    let guarded = |router: Router| stack(Without::Nothing)(router.layer(from_fn(require_key)));
    let plain = Baseline::new(MAX_BODY, TIMEOUT);
    let found = plain.violations(guarded).await;
    assert_eq!(found[0].rule, Rule::Probe, "{found:?}");
    plain
        .header(
            HeaderName::from_static("x-key"),
            HeaderValue::from_static("test"),
        )
        .assert(guarded)
        .await;
}

#[tokio::test]
#[should_panic(expected = "paused clock")]
async fn a_running_clock_is_refused() {
    let _ = rules(Without::Nothing).await;
}
