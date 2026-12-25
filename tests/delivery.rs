//! What `keel::delivery` promises: one test per default and per risk.

use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::middleware::from_fn;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{StreamExt, stream};
use keel::delivery::{self, COMPRESS_FROM, HASH_UP_TO, VersionTag};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

const JSON: [(header::HeaderName, &str); 1] = [(header::CONTENT_TYPE, "application/json")];
const GZIP: (&str, &str) = ("accept-encoding", "gzip");
const YEAR: &str = "public, max-age=31536000, immutable";

fn big() -> String {
    format!("[{}1]", "1,".repeat(4000))
}

async fn ask(app: &Router, method: Method, path: &str, headers: &[(&str, &str)]) -> Response {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::empty()).expect("request");
    app.clone().oneshot(request).await.expect("infallible")
}

async fn read(app: &Router, path: &str, headers: &[(&str, &str)]) -> Response {
    ask(app, Method::GET, path, headers).await
}

fn text(response: &Response, name: header::HeaderName) -> Option<&str> {
    response.headers().get(name).and_then(|v| v.to_str().ok())
}

async fn body(response: Response) -> Vec<u8> {
    let bytes = to_bytes(response.into_body(), 8 << 20).await;
    bytes.expect("body").to_vec()
}

/// One route `/` with this answer, inside `apply`.
fn plain<F, R>(answer: F) -> Router
where
    F: Fn() -> R + Clone + Send + Sync + 'static,
    R: IntoResponse + Send + 'static,
{
    delivery::apply(Router::new().route("/", get(async move || answer().into_response())))
}

/// The same, marked `revalidate`.
fn marked<F, R>(answer: F) -> Router
where
    F: Fn() -> R + Clone + Send + Sync + 'static,
    R: IntoResponse + Send + 'static,
{
    delivery::apply(
        Router::new()
            .route("/", get(async move || answer().into_response()))
            .route_layer(from_fn(delivery::revalidate)),
    )
}

// the no-store default

#[tokio::test]
async fn an_unmarked_answer_a_404_and_a_405_are_no_store() {
    let app = plain(|| "private");
    for (method, path, status) in [
        (Method::GET, "/", StatusCode::OK),
        (Method::GET, "/missing", StatusCode::NOT_FOUND),
        (Method::POST, "/", StatusCode::METHOD_NOT_ALLOWED),
    ] {
        let response = ask(&app, method, path, &[]).await;
        assert_eq!(response.status(), status);
        assert_eq!(text(&response, header::CACHE_CONTROL), Some("no-store"));
        assert_eq!(text(&response, header::ETAG), None);
    }
}

#[tokio::test]
async fn a_handlers_own_cache_policy_wins() {
    let app = plain(|| ([(header::CACHE_CONTROL, "public, max-age=60")], "news"));
    let response = read(&app, "/", &[]).await;
    assert_eq!(
        text(&response, header::CACHE_CONTROL),
        Some("public, max-age=60")
    );
}

#[tokio::test]
async fn a_shared_cache_never_stores_an_answer_that_sets_a_cookie() {
    let app = plain(|| {
        (
            [
                (header::CACHE_CONTROL, "public, max-age=60"),
                (header::SET_COOKIE, "session=x"),
            ],
            "hello",
        )
    });
    let response = read(&app, "/", &[]).await;
    assert_eq!(text(&response, header::CACHE_CONTROL), Some("no-store"));
}

// compression

#[tokio::test]
async fn big_json_is_compressed_with_what_the_client_accepts() {
    let app = plain(|| (JSON, big()));
    for coding in ["gzip", "zstd"] {
        let response = read(&app, "/", &[("accept-encoding", coding)]).await;
        assert_eq!(text(&response, header::CONTENT_ENCODING), Some(coding));
        assert_eq!(text(&response, header::VARY), Some("accept-encoding"));
        assert!(body(response).await.len() * 10 < big().len());
    }
    let response = read(&app, "/", &[]).await;
    assert_eq!(text(&response, header::CONTENT_ENCODING), None);
    assert_eq!(body(response).await, big().into_bytes());
}

#[tokio::test]
async fn small_encoded_and_binary_answers_are_not_compressed() {
    let small = usize::try_from(COMPRESS_FROM).expect("fits") - 1;
    let small = "a".repeat(small);
    let answers: [(&'static str, Option<&'static str>, String); 5] = [
        ("application/json", None, small),
        ("application/json", Some("br"), big()),
        ("image/png", None, big()),
        ("application/zip", None, big()),
        ("application/octet-stream", None, big()),
    ];
    for (kind, coding, content) in answers {
        let app = plain(move || {
            let mut response = ([(header::CONTENT_TYPE, kind)], content.clone()).into_response();
            if let Some(coding) = coding {
                let coding = coding.parse().expect("header");
                response
                    .headers_mut()
                    .insert(header::CONTENT_ENCODING, coding);
            }
            response
        });
        let response = read(&app, "/", &[GZIP]).await;
        assert_eq!(text(&response, header::CONTENT_ENCODING), coding, "{kind}");
    }
}

#[tokio::test]
async fn a_secret_answer_is_never_compressed_or_stored() {
    let app = delivery::apply(
        Router::new()
            .route("/", get(|| async { (JSON, big()) }))
            .route_layer(from_fn(delivery::secret)),
    );
    let response = read(&app, "/", &[GZIP]).await;
    assert_eq!(text(&response, header::CONTENT_ENCODING), None);
    assert_eq!(
        text(&response, header::CACHE_CONTROL),
        Some("no-store, no-transform")
    );
}

#[tokio::test]
async fn a_signed_in_request_from_another_site_is_not_compressed() {
    let app = plain(|| (JSON, big()));
    for (headers, compressed) in [
        (
            vec![GZIP, ("cookie", "s=1"), ("sec-fetch-site", "cross-site")],
            false,
        ),
        (
            vec![GZIP, ("cookie", "s=1"), ("sec-fetch-site", "same-site")],
            false,
        ),
        (
            vec![
                GZIP,
                ("authorization", "Bearer x"),
                ("sec-fetch-site", "cross-site"),
            ],
            false,
        ),
        (
            vec![GZIP, ("cookie", "s=1"), ("sec-fetch-site", "same-origin")],
            true,
        ),
        (vec![GZIP, ("sec-fetch-site", "cross-site")], true),
        (vec![GZIP, ("cookie", "s=1")], true),
    ] {
        let response = read(&app, "/", &headers).await;
        let coded = response.headers().contains_key(header::CONTENT_ENCODING);
        assert_eq!(coded, compressed, "{headers:?}");
        // A cache must know that the coding depends on the request, whichever one it saw first.
        assert_eq!(text(&response, header::VARY), Some("accept-encoding"));
    }
}

#[tokio::test]
async fn a_version_tag_for_if_match_survives_compression() {
    let app = plain(|| {
        let headers = [
            (header::CONTENT_TYPE, "application/json"),
            (header::ETAG, "\"v3\""),
        ];
        (headers, big())
    });
    let response = read(&app, "/", &[GZIP]).await;
    assert_eq!(text(&response, header::CONTENT_ENCODING), Some("gzip"));
    assert_eq!(text(&response, header::ETAG), Some("\"v3\""));
}

// event streams

#[tokio::test]
async fn an_event_stream_is_neither_compressed_nor_held_back() {
    let events = || async {
        let first = stream::iter([Ok::<_, Infallible>(Event::default().data("one"))]);
        Sse::new(first.chain(stream::pending()))
    };
    // Marked `revalidate` by mistake: an endless body must not be collected for its hash.
    let app = delivery::apply(
        Router::new().route("/plain", get(events)).merge(
            Router::new()
                .route("/marked", get(events))
                .route_layer(from_fn(delivery::revalidate)),
        ),
    );
    for path in ["/plain", "/marked"] {
        let limit = Duration::from_secs(5);
        let response = tokio::time::timeout(limit, read(&app, path, &[GZIP]));
        let response = response.await.expect("the headers arrive at once");
        assert_eq!(text(&response, header::CONTENT_ENCODING), None);
        assert_eq!(text(&response, header::ETAG), None);
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        let mut chunks = response.into_body().into_data_stream();
        let chunk = tokio::time::timeout(limit, chunks.next()).await;
        let chunk = chunk.expect("not buffered").expect("a chunk").expect("ok");
        assert_eq!(&chunk[..], b"data: one\n\n");
    }
}

// revalidation

#[tokio::test]
async fn a_marked_read_is_private_and_answers_304_without_a_body() {
    let app = marked(|| (JSON, big()));
    let first = read(&app, "/", &[GZIP]).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(
        text(&first, header::CACHE_CONTROL),
        Some("private, no-cache")
    );
    let tag = text(&first, header::ETAG).expect("tag").to_owned();
    assert!(tag.starts_with("W/\""), "weak, for every coding: {tag}");

    let strong = tag.trim_start_matches("W/").to_owned();
    for asked in [tag.clone(), strong, format!("\"x\", {tag}"), "*".to_owned()] {
        let again = read(&app, "/", &[GZIP, ("if-none-match", &asked)]).await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{asked}");
        assert_eq!(text(&again, header::ETAG), Some(tag.as_str()));
        assert_eq!(
            text(&again, header::CACHE_CONTROL),
            Some("private, no-cache")
        );
        assert_eq!(text(&again, header::CONTENT_ENCODING), None);
        assert_eq!(body(again).await, [] as [u8; 0]);
    }
    let other = read(&app, "/", &[("if-none-match", "\"other\"")]).await;
    assert_eq!(other.status(), StatusCode::OK);
    assert_eq!(body(other).await, big().into_bytes());
}

#[tokio::test]
async fn another_callers_body_never_matches_the_first_callers_tag() {
    let app = delivery::apply(
        Router::new()
            .route(
                "/",
                get(|headers: HeaderMap| async move {
                    match headers.get(header::COOKIE) {
                        Some(who) => who.as_bytes().to_vec().into_response(),
                        None => StatusCode::UNAUTHORIZED.into_response(),
                    }
                }),
            )
            .route_layer(from_fn(delivery::revalidate)),
    );
    let ann = read(&app, "/", &[("cookie", "ann")]).await;
    let tag = text(&ann, header::ETAG).expect("tag").to_owned();
    let bob = read(&app, "/", &[("cookie", "bob"), ("if-none-match", &tag)]).await;
    assert_eq!(bob.status(), StatusCode::OK);
    assert_eq!(body(bob).await, b"bob");
    // After a sign-out the stored answer is not confirmed either.
    let nobody = read(&app, "/", &[("if-none-match", &tag)]).await;
    assert_eq!(nobody.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(text(&nobody, header::CACHE_CONTROL), Some("no-store"));
}

#[tokio::test]
async fn a_body_over_the_limit_or_marked_no_store_is_not_tagged() {
    let limit = usize::try_from(HASH_UP_TO).expect("fits");
    let long = marked(move || "a".repeat(limit + 1));
    let refused = marked(|| ([(header::CACHE_CONTROL, "no-store")], "code"));
    for (app, length) in [(long, limit + 1), (refused, 4)] {
        let response = read(&app, "/", &[]).await;
        assert_eq!(text(&response, header::ETAG), None);
        assert_eq!(text(&response, header::CACHE_CONTROL), Some("no-store"));
        assert_eq!(body(response).await.len(), length);
    }
    let edge = marked(move || "a".repeat(limit));
    assert!(text(&read(&edge, "/", &[]).await, header::ETAG).is_some());
}

#[tokio::test]
async fn a_head_of_a_marked_read_carries_no_wrong_tag() {
    let app = marked(|| "body");
    let response = ask(&app, Method::HEAD, "/", &[]).await;
    assert_eq!(
        text(&response, header::CACHE_CONTROL),
        Some("private, no-cache")
    );
    assert_eq!(text(&response, header::ETAG), None);
}

#[tokio::test]
async fn a_304_keeps_the_answers_cookies() {
    let app = marked(|| ([(header::SET_COOKIE, "session=next")], "body"));
    let response = read(&app, "/", &[("if-none-match", "*")]).await;
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(text(&response, header::SET_COOKIE), Some("session=next"));
    assert_eq!(
        text(&response, header::CACHE_CONTROL),
        Some("private, no-cache")
    );
}

#[test]
fn a_version_tag_depends_on_the_scope_and_the_version() {
    let tag = VersionTag::new(&["ann", "en"], 7);
    assert_eq!(tag, VersionTag::new(&["ann", "en"], 7));
    for other in [
        VersionTag::new(&["bob", "en"], 7),
        VersionTag::new(&["ann", "en"], 8),
        VersionTag::new(&["anne", "n"], 7),
        VersionTag::new(&["en", "ann"], 7),
    ] {
        assert_ne!(tag, other);
    }
    let mut headers = HeaderMap::new();
    assert!(tag.not_modified(&headers).is_none());
    headers.insert(header::IF_NONE_MATCH, tag.value());
    let fresh = tag.not_modified(&headers).expect("a match");
    assert_eq!(fresh.status(), StatusCode::NOT_MODIFIED);
    assert!(
        VersionTag::new(&["bob", "en"], 7)
            .not_modified(&headers)
            .is_none()
    );
}

#[tokio::test]
async fn a_version_tag_answers_304_before_the_work() {
    let tag = VersionTag::new(&["ann"], 7);
    let handler_tag = tag.clone();
    let app = delivery::apply(
        Router::new()
            .route(
                "/",
                get(async move |headers: HeaderMap| {
                    handler_tag.not_modified(&headers).unwrap_or_else(|| {
                        ([(header::ETAG, handler_tag.value())], "the work").into_response()
                    })
                }),
            )
            .route_layer(from_fn(delivery::revalidate)),
    );
    let first = read(&app, "/", &[]).await;
    let sent = text(&first, header::ETAG).expect("tag").to_owned();
    assert_eq!(tag.value(), sent.as_str());
    let again = read(&app, "/", &[("if-none-match", &sent)]).await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        text(&again, header::CACHE_CONTROL),
        Some("private, no-cache")
    );
}

// files

/// A built page in a folder of its own, removed with the guard.
struct Site(std::path::PathBuf);

impl Site {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("keel-delivery-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).expect("folder");
        std::fs::write(dir.join("index.html"), "<html></html>").expect("page");
        std::fs::write(dir.join("assets/app-1a2b.js"), "a();".repeat(1000)).expect("script");
        Self(dir)
    }

    fn app(&self) -> Router {
        let page = ServeFile::new(self.0.join("index.html"));
        let hashed = Router::new()
            .nest_service("/assets", ServeDir::new(self.0.join("assets")))
            .nest_service("/spa", ServeDir::new(&self.0).fallback(page.clone()))
            .layer(from_fn(delivery::immutable));
        let pages = Router::new()
            .fallback_service(ServeDir::new(&self.0).fallback(page))
            .layer(from_fn(delivery::shell));
        delivery::apply(hashed.merge(pages))
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        // Best effort: a leftover temp folder harms nothing.
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[tokio::test]
async fn hashed_files_are_immutable_and_the_shell_is_revalidated() {
    let site = Site::new("policies");
    let app = site.app();
    let script = read(&app, "/assets/app-1a2b.js", &[GZIP]).await;
    assert_eq!(text(&script, header::CACHE_CONTROL), Some(YEAR));
    assert_eq!(text(&script, header::CONTENT_ENCODING), Some("gzip"));
    let tag = text(&script, header::ETAG).expect("tag").to_owned();
    assert!(tag.starts_with("W/"), "compressed bytes: {tag}");
    let again = [GZIP, ("if-none-match", tag.as_str())];
    let again = read(&app, "/assets/app-1a2b.js", &again).await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

    for path in ["/", "/index.html", "/some/page"] {
        let page = read(&app, path, &[]).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(text(&page, header::CACHE_CONTROL), Some("no-cache"));
        assert!(page.headers().contains_key(header::LAST_MODIFIED));
    }
}

#[tokio::test]
async fn a_missing_hashed_file_is_never_cached_for_a_year() {
    let site = Site::new("missing");
    let app = site.app();
    let missing = read(&app, "/assets/gone-9f9f.js", &[]).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(text(&missing, header::CACHE_CONTROL), Some("no-store"));
    // A server whose fallback answers the page, with 200, for a script that is gone.
    let page = read(&app, "/spa/gone-9f9f.js", &[]).await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(text(&page, header::CACHE_CONTROL), Some("no-store"));
}

#[tokio::test]
async fn a_range_of_a_file_is_not_compressed() {
    let site = Site::new("range");
    let app = site.app();
    let part = read(
        &app,
        "/assets/app-1a2b.js",
        &[GZIP, ("range", "bytes=0-1999")],
    )
    .await;
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(text(&part, header::CONTENT_ENCODING), None);
    assert_eq!(body(part).await.len(), 2000);
}
