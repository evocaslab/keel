//! What `keel::overload` promises: a refusal at once, exempt routes, a stream that holds its place.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test and its helpers fail by panicking"
)]

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::stream;
use keel::error::ErrorBody;
use keel::overload::{self, Overload, Refusal};
use tokio::sync::Notify;
use tokio::time::timeout;
use tower::ServiceExt as _;

#[derive(Clone, Default)]
struct Held {
    entered: Arc<Notify>,
    leave: Arc<Notify>,
}

fn app(limit: &Overload, held: &Held) -> Router {
    let held = held.clone();
    let router = Router::new()
        .route(
            "/slow",
            get(move || async move {
                held.entered.notify_one();
                held.leave.notified().await;
                "done"
            }),
        )
        .route("/quick", get(|| async { "quick" }))
        .route("/health/live", get(|| async { "ok" }))
        .route(
            "/stream",
            get(|| async {
                Body::from_stream(stream::pending::<Result<String, std::io::Error>>())
            }),
        );
    overload::apply(router, limit)
}

fn one() -> Overload {
    Overload::new(NonZeroUsize::MIN, Duration::from_secs(30)).exempt("/health/live")
}

async fn send(app: &Router, path: &str) -> Response {
    let request = Request::get(path).body(Body::empty()).unwrap();
    timeout(Duration::from_secs(1), app.clone().oneshot(request))
        .await
        .expect("an answer within a second")
        .unwrap()
}

async fn code(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
    serde_json::from_slice::<ErrorBody>(&bytes).unwrap().code
}

#[tokio::test]
async fn a_full_service_refuses_at_once_and_still_answers_its_health_route() {
    let (limit, held) = (one().retry_after(7), Held::default());
    let app = app(&limit, &held);
    let first = tokio::spawn({
        let app = app.clone();
        async move {
            let request = Request::get("/slow").body(Body::empty()).unwrap();
            app.oneshot(request).await.unwrap()
        }
    });
    held.entered.notified().await;

    let refused = send(&app, "/quick").await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.headers()[header::RETRY_AFTER], "7");
    assert_eq!(code(refused).await, "overloaded");
    assert_eq!(send(&app, "/health/live").await.status(), StatusCode::OK);
    assert_eq!((limit.refused(), limit.in_flight()), (1, 1));

    held.leave.notify_one();
    drop(first.await.unwrap());
    assert_eq!(limit.in_flight(), 0);
    assert_eq!(send(&app, "/quick").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_open_stream_keeps_its_place_until_its_body_is_dropped() {
    let limit = one();
    let app = app(&limit, &Held::default());

    let open = send(&app, "/stream").await;
    assert_eq!(open.status(), StatusCode::OK);
    assert_eq!(limit.in_flight(), 1);
    assert_eq!(
        send(&app, "/quick").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    drop(open);
    assert_eq!(send(&app, "/quick").await.status(), StatusCode::OK);
}

#[tokio::test(start_paused = true)]
async fn a_request_over_its_time_is_answered_503_and_frees_its_place() {
    let limit = one();
    let app = app(&limit, &Held::default());

    let request = Request::get("/slow").body(Body::empty()).unwrap();
    let late = app.clone().oneshot(request).await.unwrap();
    assert_eq!(late.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(late.headers()[header::RETRY_AFTER], "1");
    assert_eq!(code(late).await, "request_timeout");
    assert_eq!((limit.refused(), limit.in_flight()), (0, 0));
}

#[tokio::test]
async fn a_service_answers_a_refusal_in_its_own_format() {
    let limit = one().answer_with(|refusal| {
        let status = match refusal {
            Refusal::Full => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::GATEWAY_TIMEOUT,
        };
        (status, "own body").into_response()
    });
    let app = app(&limit, &Held::default());

    let _open = send(&app, "/stream").await;
    let refused = send(&app, "/quick").await;
    assert_eq!(refused.headers()[header::RETRY_AFTER], "1");
    let body = to_bytes(refused.into_body(), 64).await.unwrap();
    assert_eq!(&body[..], b"own body");
}

#[tokio::test]
async fn a_caller_that_leaves_frees_its_place() {
    let (limit, held) = (one(), Held::default());
    let app = app(&limit, &held);
    let left = tokio::spawn({
        let app = app.clone();
        async move {
            app.oneshot(Request::get("/slow").body(Body::empty()).unwrap())
                .await
        }
    });
    held.entered.notified().await;

    left.abort();
    assert!(left.await.is_err());
    assert_eq!(limit.in_flight(), 0);
}
