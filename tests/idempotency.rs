//! What `keel::idempotency` promises: one effect per key, and every refusal.

use std::future::{Future, ready};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Router};
use keel::clock::{Clock, FixedClock};
use keel::delivery;
use keel::idempotency::{
    self, Begin, Caller, Claim, DoNotStore, Fingerprint, Idempotency, Key, MemoryStore,
    NothingDone, Sealed, Store, StoreError, StoredResponse, assert_twice_is_once,
};
use time::{Duration, OffsetDateTime};
use tokio::sync::Notify;
use tower::ServiceExt as _;

#[derive(Clone, Default)]
struct Service {
    runs: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    leave: Arc<Notify>,
}

/// The body says what the first run does.
async fn create(State(service): State<Service>, body: Bytes) -> Response {
    let run = service.runs.fetch_add(1, Ordering::SeqCst) + 1;
    let answer = format!("made {run}");
    match (&body[..], run) {
        (b"fail", 1) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        (b"busy", 1) => StatusCode::TOO_MANY_REQUESTS.into_response(),
        (b"early", 1) => StatusCode::TOO_EARLY.into_response(),
        (b"down", 1) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        (b"undone", 1) => {
            (Extension(NothingDone), StatusCode::INTERNAL_SERVER_ERROR).into_response()
        }
        (b"unknown", _) => StatusCode::BAD_GATEWAY.into_response(),
        (b"panic", 1) => panic!("first run panics"),
        (b"wait", 1) => {
            service.entered.notify_one();
            service.leave.notified().await;
            answer.into_response()
        }
        (b"cookie", _) => ([(header::SET_COOKIE, "s=1")], answer).into_response(),
        (b"large", _) => "x".repeat(100).into_response(),
        (b"stream", _) => {
            let chunks = tokio_stream(answer);
            Response::new(chunks)
        }
        (b"timeout", 1) => StatusCode::REQUEST_TIMEOUT.into_response(),
        (b"no-store", _) => {
            ([(header::CACHE_CONTROL, "private, No-Store")], answer).into_response()
        }
        (b"marked", _) => (Extension(DoNotStore), answer).into_response(),
        (b"refuse", _) => StatusCode::CONFLICT.into_response(),
        (b"broken", _) => Response::new(Body::new(Exact(None))),
        (b"stuck", _) => Response::new(Body::new(Exact(Some(service.entered.clone())))),
        _ => (StatusCode::CREATED, [("x-run", run.to_string())], answer).into_response(),
    }
}

/// A body of a known length that never arrives: it fails, or with a `Notify` it stays pending.
struct Exact(Option<Arc<Notify>>);

impl axum::body::HttpBody for Exact {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, axum::Error>>> {
        match &self.0 {
            Some(polled) => {
                polled.notify_one();
                std::task::Poll::Pending
            }
            None => std::task::Poll::Ready(Some(Err(axum::Error::new("upstream broke")))),
        }
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(3)
    }
}

/// A body whose length is not known before it is read.
fn tokio_stream(text: String) -> Body {
    struct Once(Option<String>);
    impl axum::body::HttpBody for Once {
        type Data = Bytes;
        type Error = axum::Error;
        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, axum::Error>>> {
            std::task::Poll::Ready(
                self.0
                    .take()
                    .map(|t| Ok(http_body::Frame::data(Bytes::from(t)))),
            )
        }
    }
    Body::new(Once(Some(text)))
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(OffsetDateTime::UNIX_EPOCH))
}

fn app<S: Store>(service: &Service, config: Idempotency<S>) -> Router {
    Router::new()
        .route("/items", post(create).get(|| async { "list" }))
        .route("/other", post(create))
        .layer(from_fn_with_state(config, idempotency::apply))
        .with_state(service.clone())
}

fn config(clock: Arc<dyn Clock>, entries: usize) -> Idempotency<MemoryStore> {
    Idempotency::new(Arc::new(MemoryStore::new(
        Duration::hours(1),
        entries,
        clock,
    )))
}

fn standard(service: &Service) -> Router {
    app(service, config(clock(), 100))
}

fn request(path: &str, caller: &str, key: &str, body: impl Into<Body>) -> Request {
    let mut request = Request::post(path)
        .header("idempotency-key", key)
        .body(body.into())
        .expect("request");
    request
        .extensions_mut()
        .insert(Caller::new(caller).expect("a caller"));
    request
}

async fn send(app: &Router, request: Request) -> (StatusCode, HeaderMap, String) {
    let Ok(response) = app.clone().oneshot(request).await;
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.expect("body");
    (
        parts.status,
        parts.headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

async fn post_as(
    app: &Router,
    caller: &str,
    key: &str,
    body: &'static str,
) -> (StatusCode, String) {
    let (status, _, text) = send(app, request("/items", caller, key, body)).await;
    (status, text)
}

fn runs(service: &Service) -> usize {
    service.runs.load(Ordering::SeqCst)
}

#[tokio::test]
async fn a_repeat_gets_the_first_answer_and_runs_nothing() {
    let service = Service::default();
    let app = standard(&service);
    let first = send(&app, request("/items", "ann", "k1", "a")).await;
    let second = send(&app, request("/items", "ann", "\"k1\"", "a")).await;
    assert_eq!(runs(&service), 1);
    assert_eq!((first.0, &first.2), (second.0, &second.2));
    assert_eq!(second.0, StatusCode::CREATED);
    assert_eq!(second.1["x-run"], "1");
    assert_eq!(second.1["idempotency-replayed"], "true");
    assert!(!first.1.contains_key("idempotency-replayed"));
}

#[tokio::test]
async fn the_same_key_with_another_body_or_query_is_422() {
    let service = Service::default();
    let app = standard(&service);
    post_as(&app, "ann", "k1", "a").await;
    let other_body = post_as(&app, "ann", "k1", "b").await;
    let other_query = send(&app, request("/items?dry=1", "ann", "k1", "a")).await;
    assert_eq!(other_body.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(other_body.1.contains("idempotency_key_reused"));
    assert_eq!(other_query.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn another_caller_and_another_path_have_their_own_keys() {
    let service = Service::default();
    let app = standard(&service);
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
    assert_eq!(post_as(&app, "bob", "k1", "a").await.1, "made 2");
    let other = send(&app, request("/other", "ann", "k1", "a")).await;
    assert_eq!(other.2, "made 3");
}

#[test]
fn a_blank_id_is_no_caller() {
    assert_eq!(Caller::new(""), None);
    assert_eq!(Caller::new("  "), None);
    assert_eq!(Caller::new("ann").expect("a caller").id(), "ann");
}

#[tokio::test]
async fn nested_routers_do_not_share_keys() {
    let service = Service::default();
    let inner = standard(&service);
    let app = Router::new().nest("/a", inner.clone()).nest("/b", inner);
    let first = send(&app, request("/a/items", "ann", "k1", "a")).await;
    let second = send(&app, request("/b/items", "ann", "k1", "a")).await;
    assert_eq!((first.2.as_str(), second.2.as_str()), ("made 1", "made 2"));
}

#[tokio::test]
async fn of_two_calls_at_once_exactly_one_runs() {
    let service = Service::default();
    let app = standard(&service);
    let first = tokio::spawn({
        let app = app.clone();
        async move { post_as(&app, "ann", "k1", "wait").await }
    });
    service.entered.notified().await;
    let second = post_as(&app, "ann", "k1", "wait").await;
    assert_eq!(second.0, StatusCode::CONFLICT);
    assert!(second.1.contains("idempotency_in_progress"));
    service.leave.notify_one();
    assert_eq!(first.await.expect("first").0, StatusCode::OK);
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn an_answer_that_says_nothing_was_done_frees_the_key() {
    for body in ["busy", "early", "down", "undone"] {
        let service = Service::default();
        let app = standard(&service);
        post_as(&app, "ann", "k1", body).await;
        assert_eq!(
            post_as(&app, "ann", "k1", body).await.0,
            StatusCode::CREATED
        );
        assert_eq!(runs(&service), 2, "{body}");
    }
}

/// `fail` and `unknown` count their run, as a commit does, and answer 500 and 502 after it.
#[tokio::test]
async fn a_commit_and_then_a_server_error_never_runs_twice() {
    for body in ["fail", "unknown"] {
        let service = Service::default();
        let app = standard(&service);
        let first = send(&app, request("/items", "ann", "k1", body)).await;
        assert!(first.0.is_server_error(), "{body}");
        assert_eq!(first.1["idempotency-stored"], "false", "{body}");
        let second = post_as(&app, "ann", "k1", body).await;
        assert_eq!(second.0, StatusCode::CONFLICT, "{body}");
        assert!(second.1.contains("idempotency_outcome_unknown"), "{body}");
        assert_eq!(runs(&service), 1, "{body}");
    }
}

/// Send a first call that waits in the handler, and drop it there, as a closed connection or an outer limit does.
async fn leave_during_the_run(app: &Router, service: &Service) {
    let dropped = tokio::spawn({
        let app = app.clone();
        async move { post_as(&app, "ann", "k1", "wait").await }
    });
    service.entered.notified().await;
    dropped.abort();
    assert!(dropped.await.expect_err("aborted").is_cancelled());
}

#[tokio::test]
async fn a_panic_reaches_the_caller_and_keeps_the_key() {
    let service = Service::default();
    let app = standard(&service);
    let panicked = tokio::spawn({
        let app = app.clone();
        async move { post_as(&app, "ann", "k1", "panic").await }
    });
    assert!(panicked.await.expect_err("a panic").is_panic());
    let second = post_as(&app, "ann", "k1", "panic").await;
    assert_eq!(second.0, StatusCode::CONFLICT);
    assert!(second.1.contains("idempotency_outcome_unknown"));
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn work_goes_on_when_its_caller_leaves_and_the_repeat_gets_the_answer() {
    let service = Service::default();
    let config = config(clock(), 100);
    let app = app(&service, config.clone());
    leave_during_the_run(&app, &service).await;
    let early = post_as(&app, "ann", "k1", "wait").await;
    assert!(early.1.contains("idempotency_in_progress"), "{}", early.1);
    service.leave.notify_one();
    config.idle().await;
    let late = send(&app, request("/items", "ann", "k1", "wait")).await;
    assert_eq!((late.0, late.2.as_str()), (StatusCode::OK, "made 1"));
    assert_eq!(late.1["idempotency-replayed"], "true");
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn idle_waits_for_work_whose_caller_left() {
    let service = Service::default();
    let config = config(clock(), 100);
    let app = app(&service, config.clone());
    config.idle().await;
    leave_during_the_run(&app, &service).await;
    let limit = std::time::Duration::from_millis(20);
    assert!(!keel::shutdown::drain(config.idle(), limit).await);
    service.leave.notify_one();
    config.idle().await;
}

#[tokio::test]
async fn work_whose_caller_left_counts_against_the_cap() {
    let service = Service::default();
    let config = config(clock(), 100).runs_max(1);
    let app = app(&service, config.clone());
    leave_during_the_run(&app, &service).await;
    let refused = post_as(&app, "bob", "b1", "a").await;
    assert_eq!(refused.0, StatusCode::SERVICE_UNAVAILABLE);
    assert!(refused.1.contains("idempotency_busy"), "{}", refused.1);
    assert_eq!(runs(&service), 1);
    service.leave.notify_one();
    config.idle().await;
    assert_eq!(post_as(&app, "bob", "b1", "a").await.1, "made 2");
}

/// Never answers `begin`.
struct Hangs;

impl Store for Hangs {
    fn begin(
        &self,
        _: &Key,
        _: Fingerprint,
    ) -> impl Future<Output = Result<Begin, StoreError>> + Send {
        std::future::pending()
    }

    fn complete(
        &self,
        _: &Claim,
        _: Option<StoredResponse>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Ok(()))
    }

    fn release(&self, _: &Claim) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Ok(()))
    }

    fn seal(&self, _: &Claim, _: Sealed) {}
}

#[tokio::test]
async fn a_store_that_hangs_is_503_and_does_not_block_idle() {
    let service = Service::default();
    let limit = std::time::Duration::from_millis(20);
    let config = Idempotency::new(Arc::new(Hangs)).run_max(limit);
    let refused = post_as(&app(&service, config.clone()), "ann", "k1", "a").await;
    assert_eq!(refused.0, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        refused.1.contains("idempotency_unavailable"),
        "{}",
        refused.1
    );
    config.idle().await;
    assert_eq!(runs(&service), 0);
}

#[tokio::test]
async fn work_that_was_stopped_has_an_unknown_outcome_and_never_runs_again() {
    let limit = std::time::Duration::from_millis(20);
    // `wait`: the layer's own limit; `timeout`: a limit between the layer and the handler.
    for (body, status) in [
        ("wait", StatusCode::GATEWAY_TIMEOUT),
        ("timeout", StatusCode::REQUEST_TIMEOUT),
    ] {
        let service = Service::default();
        let app = app(&service, config(clock(), 100).run_max(limit));
        let first = send(&app, request("/items", "ann", "k1", body)).await;
        assert_eq!(first.0, status, "{body}");
        assert_eq!(first.1["idempotency-stored"], "false", "{body}");
        let second = post_as(&app, "ann", "k1", body).await;
        assert_eq!(second.0, StatusCode::CONFLICT, "{body}");
        assert!(second.1.contains("idempotency_outcome_unknown"), "{body}");
        assert_eq!(runs(&service), 1, "{body}");
    }
}

#[tokio::test]
async fn an_answer_that_breaks_keeps_the_key_and_says_so() {
    let service = Service::default();
    let app = standard(&service);
    let first = send(&app, request("/items", "ann", "k1", "broken")).await;
    assert_eq!(first.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(first.1["idempotency-stored"], "false");
    let second = post_as(&app, "ann", "k1", "broken").await;
    assert!(second.1.contains("idempotency_not_stored"), "{}", second.1);
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn a_caller_that_leaves_while_the_answer_is_read_keeps_the_key() {
    let service = Service::default();
    let config = config(clock(), 100).run_max(std::time::Duration::from_millis(20));
    let app = app(&service, config.clone());
    let dropped = tokio::spawn({
        let app = app.clone();
        async move { post_as(&app, "ann", "k1", "stuck").await }
    });
    service.entered.notified().await;
    dropped.abort();
    assert!(dropped.await.expect_err("aborted").is_cancelled());
    config.idle().await;
    let second = post_as(&app, "ann", "k1", "stuck").await;
    assert!(second.1.contains("idempotency_not_stored"), "{}", second.1);
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn a_client_error_is_an_answer_and_is_replayed() {
    let service = Service::default();
    let app = standard(&service);
    post_as(&app, "ann", "k1", "refuse").await;
    // The layer's own refusals are 409 too, so the header says that this is the handler's answer.
    let (status, headers, body) = send(&app, request("/items", "ann", "k1", "refuse")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(headers["idempotency-replayed"], "true");
    assert_eq!(body, "");
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn a_cookie_a_stream_or_a_large_answer_is_not_stored_and_says_so() {
    for (body, length) in [
        ("cookie", 6),
        ("large", 100),
        ("stream", 6),
        ("no-store", 6),
        ("marked", 6),
    ] {
        let service = Service::default();
        let app = app(&service, config(clock(), 100).response_max(50));
        let first = send(&app, request("/items", "ann", "k1", body)).await;
        assert_eq!(first.0, StatusCode::OK, "{body}");
        assert_eq!(first.2.len(), length, "{body}");
        assert_eq!(first.1["idempotency-stored"], "false", "{body}");
        let second = post_as(&app, "ann", "k1", body).await;
        assert_eq!(second.0, StatusCode::CONFLICT, "{body}");
        assert!(second.1.contains("idempotency_not_stored"), "{body}");
        assert_eq!(runs(&service), 1, "{body}");
    }
}

#[tokio::test]
async fn an_oversized_request_body_is_refused_and_does_not_run() {
    let service = Service::default();
    let app = app(&service, config(clock(), 100).request_max(4));
    assert_eq!(
        post_as(&app, "ann", "k1", "12345").await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(runs(&service), 0);
}

#[tokio::test]
async fn without_a_key_or_on_get_the_request_passes() {
    let service = Service::default();
    let app = standard(&service);
    for _ in 0..2 {
        let plain = Request::post("/items")
            .body(Body::from("a"))
            .expect("request");
        assert_eq!(send(&app, plain).await.0, StatusCode::CREATED);
    }
    assert_eq!(runs(&service), 2);
    let get = Request::get("/items")
        .header("idempotency-key", "k1")
        .body(Body::empty())
        .expect("request");
    assert_eq!(send(&app, get).await.2, "list");
}

#[tokio::test]
async fn a_required_or_bad_key_is_400_and_no_caller_is_500() {
    let service = Service::default();
    let app = app(&service, config(clock(), 100).require_key());
    let plain = Request::post("/items")
        .body(Body::empty())
        .expect("request");
    assert!(
        send(&app, plain)
            .await
            .2
            .contains("idempotency_key_missing")
    );
    let long = "k".repeat(idempotency::KEY_MAX + 1);
    for key in ["", "\"\"", long.as_str(), "a\tb"] {
        let answer = send(&app, request("/items", "ann", key, "a")).await;
        assert_eq!(answer.0, StatusCode::BAD_REQUEST, "{key:?}");
    }
    let mut twice = request("/items", "ann", "k1", "a");
    twice
        .headers_mut()
        .append("idempotency-key", "k2".parse().expect("value"));
    assert_eq!(send(&app, twice).await.0, StatusCode::BAD_REQUEST);
    let anonymous = Request::post("/items")
        .header("idempotency-key", "k1")
        .body(Body::empty())
        .expect("request");
    assert_eq!(
        send(&app, anonymous).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(runs(&service), 0);
}

#[tokio::test]
async fn a_key_is_forgotten_after_its_lifetime_or_when_the_store_is_full() {
    let service = Service::default();
    let time = clock();
    let app = app(&service, config(time.clone(), 2));
    post_as(&app, "ann", "k1", "a").await;
    time.advance(Duration::minutes(59));
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
    time.advance(Duration::minutes(1));
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 2");
    post_as(&app, "ann", "k2", "a").await;
    post_as(&app, "ann", "k3", "a").await;
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 5");
}

#[tokio::test]
async fn a_store_full_of_running_requests_refuses_new_keys() {
    let service = Service::default();
    let app = app(&service, config(clock(), 1));
    let first = tokio::spawn({
        let app = app.clone();
        async move { post_as(&app, "ann", "k1", "wait").await }
    });
    service.entered.notified().await;
    let second = post_as(&app, "ann", "k2", "a").await;
    assert_eq!(second.0, StatusCode::SERVICE_UNAVAILABLE);
    service.leave.notify_one();
    first.await.expect("first");
    assert_eq!(runs(&service), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_many_equal_calls_at_the_same_moment_exactly_one_runs() {
    for _ in 0..50 {
        let service = Service::default();
        let app = standard(&service);
        let start = Arc::new(tokio::sync::Barrier::new(8));
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let (app, start) = (app.clone(), Arc::clone(&start));
                tokio::spawn(async move {
                    start.wait().await;
                    post_as(&app, "ann", "k1", "a").await
                })
            })
            .collect();
        for call in calls {
            let (status, text) = call.await.expect("call");
            let first_or_replay = status == StatusCode::CREATED && text == "made 1";
            assert!(
                first_or_replay || text.contains("idempotency_in_progress"),
                "{status} {text}"
            );
        }
        assert_eq!(runs(&service), 1);
    }
}

/// Takes keys as the memory store does, and cannot keep an answer or free a key.
struct CannotWrite(MemoryStore);

impl Store for CannotWrite {
    fn begin(
        &self,
        key: &Key,
        fingerprint: Fingerprint,
    ) -> impl Future<Output = Result<Begin, StoreError>> + Send {
        self.0.begin(key, fingerprint)
    }

    fn complete(
        &self,
        _: &Claim,
        _: Option<StoredResponse>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Err(StoreError("disk full".to_owned())))
    }

    fn release(&self, _: &Claim) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Err(StoreError("disk full".to_owned())))
    }

    fn seal(&self, claim: &Claim, why: Sealed) {
        self.0.seal(claim, why);
    }
}

#[tokio::test]
async fn a_store_that_cannot_write_never_makes_a_repeat_run() {
    for (body, status, code) in [
        ("a", StatusCode::CREATED, "idempotency_not_stored"),
        (
            "busy",
            StatusCode::TOO_MANY_REQUESTS,
            "idempotency_outcome_unknown",
        ),
    ] {
        let service = Service::default();
        let store = CannotWrite(MemoryStore::new(Duration::hours(1), 100, clock()));
        let app = app(&service, Idempotency::new(Arc::new(store)));
        let first = send(&app, request("/items", "ann", "k1", body)).await;
        assert_eq!(first.0, status);
        assert!(!first.2.contains("disk full"));
        if status.is_success() {
            assert_eq!(first.1["idempotency-stored"], "false");
        }
        let second = post_as(&app, "ann", "k1", body).await;
        assert_eq!(second.0, StatusCode::CONFLICT);
        assert!(second.1.contains(code), "{}", second.1);
        assert_eq!(runs(&service), 1);
    }
}

fn claim(token: u64) -> Claim {
    Claim {
        key: Key {
            caller: Caller::new("ann").expect("a caller"),
            method: Method::POST,
            path: "/items".to_owned(),
            key: "k1".to_owned(),
        },
        token,
    }
}

#[tokio::test]
async fn a_run_that_lost_its_key_cannot_end_or_free_the_next_run() {
    let store = MemoryStore::new(Duration::hours(1), 100, clock());
    let print = Fingerprint([0; 32]);
    let begin = async || store.begin(&claim(0).key, print).await.expect("begin");
    let Begin::Started(old) = begin().await else {
        panic!("the key is free");
    };
    store.release(&claim(old)).await.expect("release");
    let Begin::Started(new) = begin().await else {
        panic!("the key is free again");
    };
    assert_ne!(old, new);

    store.release(&claim(old)).await.expect("no effect");
    assert!(matches!(begin().await, Begin::InProgress));
    store.seal(&claim(old), Sealed::Unknown);
    assert!(matches!(begin().await, Begin::InProgress));
    assert!(store.complete(&claim(old), None).await.is_err());
    assert!(matches!(begin().await, Begin::InProgress));

    store.complete(&claim(new), None).await.expect("complete");
    assert!(matches!(begin().await, Begin::Sealed(Sealed::NotStored)));
}

/// `delivery::secret` and `do_not_store` hold on either side of the layer.
#[tokio::test]
async fn a_marked_route_is_never_stored_whatever_the_order() {
    let service = Service::default();
    let layer = || from_fn_with_state(config(clock(), 100), idempotency::apply::<MemoryStore>);
    let route = || Router::new().route("/items", post(create));
    let apps = [
        route().layer(from_fn(delivery::secret)).layer(layer()),
        route().layer(layer()).layer(from_fn(delivery::secret)),
        route()
            .layer(from_fn(idempotency::do_not_store))
            .layer(layer()),
        route()
            .layer(layer())
            .layer(from_fn(idempotency::do_not_store)),
    ];
    for (index, app) in apps.into_iter().enumerate() {
        let app = app.with_state(service.clone());
        let first = send(&app, request("/items", "ann", "k1", "a")).await;
        assert_eq!(first.0, StatusCode::CREATED, "{index}");
        assert_eq!(first.1["idempotency-stored"], "false", "{index}");
        let second = post_as(&app, "ann", "k1", "a").await;
        assert_eq!(second.0, StatusCode::CONFLICT, "{index}");
        assert!(second.1.contains("idempotency_not_stored"), "{index}");
        assert_eq!(runs(&service), index + 1);
    }
}

/// With `delivery::apply` inside, every answer arrives as `no-store`: nothing is stored, and nothing runs twice.
#[tokio::test]
async fn delivery_inside_the_layer_stores_nothing() {
    let service = Service::default();
    let inner = Router::new()
        .route("/items", post(create))
        .with_state(service.clone());
    let wrong = delivery::apply(inner.clone())
        .layer(from_fn_with_state(config(clock(), 100), idempotency::apply));
    let right =
        delivery::apply(inner.layer(from_fn_with_state(config(clock(), 100), idempotency::apply)));
    let first = send(&wrong, request("/items", "ann", "k1", "a")).await;
    assert_eq!(first.1["idempotency-stored"], "false");
    assert_eq!(
        post_as(&wrong, "ann", "k1", "a").await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(runs(&service), 1);
    for _ in 0..2 {
        assert_eq!(post_as(&right, "ann", "k1", "a").await.1, "made 2");
    }
}

#[test]
fn debug_shows_no_stored_header_or_body() {
    let mut headers = HeaderMap::new();
    headers.insert("x-token", HeaderValue::from_static("hunter2"));
    let answer = StoredResponse {
        status: StatusCode::OK,
        headers,
        body: Bytes::from_static(b"hunter3"),
    };
    let text = format!("{answer:?} {:?}", Begin::Replay(answer.clone()));
    assert!(!text.contains("hunter"), "{text}");
    assert!(!text.contains("x-token"), "{text}");
}

#[tokio::test]
async fn a_busy_caller_forgets_only_their_own_keys() {
    let service = Service::default();
    let store = MemoryStore::new(Duration::hours(1), 3, clock()).per_caller(2);
    let app = app(&service, Idempotency::new(Arc::new(store)));
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
    for key in ["b1", "b2", "b3", "b4"] {
        assert_eq!(post_as(&app, "bob", key, "a").await.0, StatusCode::CREATED);
    }
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
    assert_eq!(runs(&service), 5);
}

#[tokio::test]
async fn a_full_store_makes_room_from_the_caller_who_holds_the_most() {
    let service = Service::default();
    let store = MemoryStore::new(Duration::hours(1), 4, clock()).per_caller(3);
    let app = app(&service, Idempotency::new(Arc::new(store)));
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
    for key in ["b1", "b2", "b3"] {
        post_as(&app, "bob", key, "a").await;
    }
    assert_eq!(post_as(&app, "cid", "c1", "a").await.1, "made 5");
    assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
    assert_eq!(post_as(&app, "cid", "c1", "a").await.1, "made 5");
    assert_eq!(post_as(&app, "bob", "b2", "a").await.1, "made 3");
    // The oldest key of the largest caller lost its protection.
    assert_eq!(post_as(&app, "bob", "b1", "a").await.1, "made 6");
}

#[tokio::test]
async fn an_unknown_outcome_is_never_forgotten_to_make_room() {
    let service = Service::default();
    let store = MemoryStore::new(Duration::hours(1), 2, clock()).per_caller(2);
    let app = app(&service, Idempotency::new(Arc::new(store)));
    post_as(&app, "ann", "u1", "unknown").await;
    post_as(&app, "ann", "k1", "a").await;
    // `k1` makes room, not the older `u1`.
    assert_eq!(post_as(&app, "bob", "b1", "a").await.1, "made 3");
    let kept = post_as(&app, "ann", "u1", "unknown").await;
    assert!(kept.1.contains("idempotency_outcome_unknown"), "{}", kept.1);
    post_as(&app, "bob", "u2", "unknown").await;
    let refused = post_as(&app, "cid", "c1", "a").await;
    assert_eq!(refused.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(runs(&service), 4);
}

#[tokio::test]
async fn a_store_that_an_outage_filled_recovers_and_keeps_its_answers() {
    for (set, minutes) in [(None, 60), (Some(Duration::minutes(10)), 10)] {
        let service = Service::default();
        let time = clock();
        let mut store = MemoryStore::new(Duration::hours(24), 3, time.clone()).per_caller(2);
        if let Some(lifetime) = set {
            store = store.unknown_lifetime(lifetime);
        }
        let app = app(&service, Idempotency::new(Arc::new(store)));
        assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
        for key in ["u1", "u2"] {
            post_as(&app, "bob", key, "unknown").await;
        }
        time.advance(Duration::minutes(minutes - 1));
        let refused = post_as(&app, "bob", "b1", "a").await;
        assert_eq!(refused.0, StatusCode::SERVICE_UNAVAILABLE);
        time.advance(Duration::minutes(1));
        assert_eq!(post_as(&app, "cid", "c1", "a").await.1, "made 4");
        assert_eq!(post_as(&app, "bob", "b1", "a").await.1, "made 5");
        assert_eq!(post_as(&app, "ann", "k1", "a").await.1, "made 1");
    }
}

#[tokio::test]
async fn headers_over_the_cap_are_not_stored_and_a_long_path_is_refused() {
    let service = Service::default();
    let app = app(&service, config(clock(), 100).headers_max(40));
    let first = send(&app, request("/items", "ann", "k1", "a")).await;
    assert_eq!(first.0, StatusCode::CREATED);
    assert_eq!(first.1["idempotency-stored"], "false");
    // The layer sits on the router's routes, so the fallback answers a long unknown path through it too.
    let path = format!("/{}", "x".repeat(idempotency::PATH_MAX));
    let long = send(&app, request(&path, "ann", "k2", "a")).await;
    assert_eq!(long.0, StatusCode::URI_TOO_LONG);
    assert_eq!(runs(&service), 1);
}

#[tokio::test]
async fn the_helper_passes_for_a_route_behind_the_layer() {
    let service = Service::default();
    assert_twice_is_once(
        standard(&service),
        || request("/items", "ann", "k1", "a"),
        || async { runs(&service) },
    )
    .await;
}

#[tokio::test]
#[should_panic(expected = "the second call had a second effect")]
async fn the_helper_fails_for_a_route_without_the_layer() {
    let service = Service::default();
    let bare = Router::new()
        .route("/items", post(create))
        .with_state(service.clone());
    assert_twice_is_once(
        bare,
        || request("/items", "ann", "k1", "a"),
        || async { runs(&service) },
    )
    .await;
}
