//! What `keel::delivery` promises: one test per default and per risk.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, HttpBody, to_bytes};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, header};
use axum::middleware::from_fn;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::{StreamExt, stream};
use http_body::{Frame, SizeHint};
use keel::delivery::{self, COMPRESS_FROM, Caller, HASH_UP_TO, VersionTag, View};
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

/// Every name in every `Vary` line.
fn vary(response: &Response) -> Vec<String> {
    let lines = response.headers().get_all(header::VARY).iter();
    lines
        .flat_map(|line| line.to_str().expect("text").split(','))
        .map(|name| name.trim().to_owned())
        .collect()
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

#[tokio::test]
async fn an_error_is_never_stored_whatever_the_handler_said() {
    for status in [StatusCode::NOT_FOUND, StatusCode::INTERNAL_SERVER_ERROR] {
        let app = plain(move || (status, [(header::CACHE_CONTROL, YEAR)], "sorry"));
        let response = read(&app, "/", &[]).await;
        assert_eq!(response.status(), status);
        assert_eq!(text(&response, header::CACHE_CONTROL), Some("no-store"));
    }
}

#[tokio::test]
async fn a_private_answer_that_may_be_stored_varies_by_credentials() {
    let own = plain(|| ([(header::CACHE_CONTROL, "private, max-age=60")], "mine"));
    let response = read(&own, "/", &[]).await;
    assert_eq!(vary(&response), ["cookie", "authorization"]);

    let listed = [
        (header::CACHE_CONTROL, "private, max-age=60"),
        (header::VARY, "Cookie"),
    ];
    let listed = plain(move || (listed.clone(), "mine"));
    let response = read(&listed, "/", &[]).await;
    assert_eq!(vary(&response), ["Cookie", "authorization"]);

    let app = marked(|| "body");
    let first = read(&app, "/", &[]).await;
    assert_eq!(vary(&first), ["cookie", "authorization"]);
    let tag = text(&first, header::ETAG).expect("tag").to_owned();
    let again = read(&app, "/", &[("if-none-match", &tag)]).await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(vary(&again), ["accept-encoding", "cookie", "authorization"]);
}

// compression

#[tokio::test]
async fn no_request_fails_for_its_accept_encoding() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let site = Site::new("encodings");
    let app = delivery::apply(Router::new().route(
        "/save",
        post(async move || {
            seen.fetch_add(1, Ordering::SeqCst);
            (JSON, big())
        }),
    ));
    let refusals = [
        "identity;q=0",
        "identity; q=0.000",
        "IDENTITY;Q=0",
        "*;q=0",
        "gzip;q=0, identity;q=0",
        "identity;q=0, *;q=0",
    ];
    for refusal in refusals {
        let asked = [("accept-encoding", refusal)];
        let saved = ask(&app, Method::POST, "/save", &asked).await;
        assert_eq!(saved.status(), StatusCode::OK, "{refusal}");
        assert_eq!(text(&saved, header::CONTENT_ENCODING), None, "{refusal}");
        assert_eq!(body(saved).await, big().into_bytes());
        let script = read(&site.app(), "/assets/app-1a2b.js", &asked).await;
        assert_eq!(script.status(), StatusCode::OK, "{refusal}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), refusals.len());

    // What the client does accept still counts.
    for (accepted, coding) in [
        ("gzip, identity;q=0", Some("gzip")),
        ("br;q=0.5, gzip;q=0.9", Some("gzip")),
        ("identity, gzip;q=0.5", None),
    ] {
        let asked = [("accept-encoding", accepted)];
        let saved = ask(&app, Method::POST, "/save", &asked).await;
        assert_eq!(text(&saved, header::CONTENT_ENCODING), coding, "{accepted}");
    }
}

#[tokio::test]
async fn big_json_is_compressed_with_what_the_client_accepts() {
    let app = plain(|| (JSON, big()));
    for coding in ["gzip", "br"] {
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
async fn a_request_from_another_site_is_not_compressed() {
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
        // No credentials to see: a proxy or the network may still sign the caller in.
        (vec![GZIP, ("sec-fetch-site", "cross-site")], false),
        (vec![GZIP, ("sec-fetch-site", "same-site")], false),
        (vec![GZIP, ("sec-fetch-site", "none")], true),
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

#[tokio::test]
async fn a_strong_tag_is_never_weakened_at_any_size() {
    for policy in ["private, no-cache", "public, max-age=60", "no-store"] {
        for content in ["{}".to_owned(), big()] {
            let answer = move || {
                let headers = [
                    (header::CONTENT_TYPE, "application/json"),
                    (header::CACHE_CONTROL, policy),
                    (header::ETAG, "\"v3\""),
                ];
                (headers, content.clone())
            };
            for app in [plain(answer.clone()), marked(answer)] {
                let response = read(&app, "/", &[GZIP]).await;
                assert_eq!(text(&response, header::ETAG), Some("\"v3\""), "{policy}");
                // The same strong tag must not name two different bodies in a cache.
                let coded = response.headers().contains_key(header::CONTENT_ENCODING);
                assert!(!coded || policy == "no-store", "{policy}");
            }
        }
    }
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
        // axum's `Sse` says `no-cache`, which would let a cache keep it.
        assert_eq!(text(&response, header::CACHE_CONTROL), Some("no-store"));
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
async fn a_handlers_own_tag_never_confirms_another_callers_answer() {
    // Both rows are at version 3; only the body tells them apart.
    let app = delivery::apply(
        Router::new()
            .route(
                "/me",
                get(|headers: HeaderMap| async move {
                    let who = headers[header::COOKIE].as_bytes().to_vec();
                    ([(header::ETAG, "\"v3\"")], who)
                }),
            )
            .route_layer(from_fn(delivery::revalidate)),
    );
    let ann = read(&app, "/me", &[("cookie", "ann")]).await;
    let tag = text(&ann, header::ETAG).expect("tag").to_owned();
    assert_eq!(text(&ann, header::CACHE_CONTROL), Some("no-store"));
    let asked = [("cookie", "bob"), ("if-none-match", tag.as_str())];
    let bob = read(&app, "/me", &asked).await;
    assert_eq!(bob.status(), StatusCode::OK);
    assert_eq!(body(bob).await, b"bob");
}

#[tokio::test]
async fn a_mark_keeps_a_handlers_no_transform() {
    let app = marked(|| {
        let headers = [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-transform"),
        ];
        (headers, big())
    });
    let response = read(&app, "/", &[GZIP]).await;
    assert_eq!(text(&response, header::CONTENT_ENCODING), None);
    assert_eq!(
        text(&response, header::CACHE_CONTROL),
        Some("private, no-cache, no-transform")
    );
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

fn person(id: &str) -> Caller<'_> {
    Caller::signed_in(id).expect("an id")
}

#[test]
fn a_caller_without_an_id_is_refused_and_everyone_is_nobody_in_particular() {
    for nobody in ["", " ", "\t\n"] {
        assert_eq!(Caller::signed_in(nobody), None, "{nobody:?}");
    }
    let public = VersionTag::new(Caller::PUBLIC_SAME_FOR_EVERYONE, &["en"], 7);
    assert_eq!(
        public,
        VersionTag::new(Caller::PUBLIC_SAME_FOR_EVERYONE, &["en"], 7)
    );
    assert_ne!(public, VersionTag::new(person("ann"), &["en"], 7));
}

#[test]
fn a_version_tag_depends_on_the_scope_and_the_version() {
    let tag = VersionTag::new(person("ann"), &["en"], 7);
    assert_eq!(tag, VersionTag::new(person("ann"), &["en"], 7));
    for other in [
        VersionTag::new(person("bob"), &["en"], 7),
        VersionTag::new(person("ann"), &["en"], 8),
        VersionTag::new(person("anne"), &["n"], 7),
        VersionTag::new(person("en"), &["ann"], 7),
    ] {
        assert_ne!(tag, other);
    }
    let mut headers = HeaderMap::new();
    assert!(tag.not_modified(&headers).is_none());
    let sent = (tag.clone(), ()).into_response().headers()[header::ETAG].clone();
    headers.insert(header::IF_NONE_MATCH, sent);
    let fresh = tag.not_modified(&headers).expect("a match");
    assert_eq!(fresh.status(), StatusCode::NOT_MODIFIED);
    assert!(
        VersionTag::new(person("bob"), &["en"], 7)
            .not_modified(&headers)
            .is_none()
    );
}

#[test]
fn every_part_of_a_view_changes_the_tag() {
    let (uri, page_2) = ("/items?page=1", "/items?page=2");
    let (uri, page_2): (Uri, Uri) = (uri.parse().expect("uri"), page_2.parse().expect("uri"));
    let view = View {
        uri: &uri,
        permissions: "member",
        language: "en",
        build: "1.2.0",
        schema: "12",
    };
    let tag =
        |view: &View<'_>, versions: &[&str]| VersionTag::of_view(person("ann"), view, versions);
    let base = tag(&view, &["7", "3"]);
    assert_eq!(base, tag(&view, &["7", "3"]));
    let changed = [
        View {
            uri: &page_2,
            ..view
        },
        View {
            permissions: "",
            ..view
        },
        View {
            language: "uk",
            ..view
        },
        View {
            build: "1.2.1",
            ..view
        },
        View {
            schema: "13",
            ..view
        },
    ];
    for other in &changed {
        assert_ne!(base, tag(other, &["7", "3"]), "{other:?}");
    }
    for versions in [&["7", "4"][..], &["7"], &["73"], &["3", "7"], &[]] {
        assert_ne!(base, tag(&view, versions), "{versions:?}");
    }
    assert_ne!(base, VersionTag::of_view(person("bob"), &view, &["7", "3"]));
}

/// A list with a change counter, read by the person in `x-person`; counts how often the body is built.
#[derive(Default)]
struct Counted {
    version: AtomicUsize,
    built: AtomicUsize,
    /// A write that lands while the next body is being read.
    write_during_read: AtomicBool,
}

fn counted(data: &Arc<Counted>) -> Router {
    let data = Arc::clone(data);
    let items = async move |uri: Uri, headers: HeaderMap| {
        let who = headers["x-person"].to_str().expect("text");
        let view = View {
            uri: &uri,
            permissions: "",
            language: "",
            build: "",
            schema: "",
        };
        let version = data.version.load(Ordering::SeqCst).to_string();
        let tag = VersionTag::of_view(person(who), &view, &[&version]);
        tag.or_read(&headers, async || {
            data.built.fetch_add(1, Ordering::SeqCst);
            if data.write_during_read.swap(false, Ordering::SeqCst) {
                data.version.fetch_add(1, Ordering::SeqCst);
            }
            Ok::<_, StatusCode>("the same text")
        })
        .await
    };
    delivery::apply(
        Router::new()
            .route("/", get(items))
            .route_layer(from_fn(delivery::revalidate)),
    )
}

async fn read_as(app: &Router, who: &str, tag: Option<HeaderValue>) -> Response {
    let mut headers = vec![("x-person", who)];
    if let Some(tag) = &tag {
        headers.push(("if-none-match", tag.to_str().expect("text")));
    }
    read(app, "/", &headers).await
}

#[tokio::test]
async fn an_unchanged_view_is_not_built_again() {
    let data = Arc::new(Counted::default());
    let app = counted(&data);
    delivery::assert_no_changes_is_304(
        async |tag| read_as(&app, "ann", tag).await,
        async || {
            data.version.fetch_add(1, Ordering::SeqCst);
        },
        async |tag| read_as(&app, "bob", tag).await,
    )
    .await;
    // The first read, the other person's and the one after the write; not the unchanged one.
    assert_eq!(data.built.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_write_during_the_read_is_not_hidden() {
    let data = Arc::new(Counted::default());
    let app = counted(&data);
    data.write_during_read.store(true, Ordering::SeqCst);
    let first = read_as(&app, "ann", None).await;
    let tag = first.headers()[header::ETAG].clone();
    let next = read_as(&app, "ann", Some(tag)).await;
    assert_eq!(next.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_failed_read_is_passed_on_without_a_tag() {
    let tag = VersionTag::new(person("ann"), &[], 7);
    let read = async || Err::<&str, _>(StatusCode::BAD_GATEWAY);
    let failed = tag.or_read(&HeaderMap::new(), read).await;
    assert_eq!(failed.expect_err("an error"), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
#[should_panic(expected = "the write stayed hidden")]
async fn the_assertion_finds_a_write_the_version_misses() {
    let app = counted(&Arc::default());
    delivery::assert_no_changes_is_304(
        async |tag| read_as(&app, "ann", tag).await,
        async || {},
        async |tag| read_as(&app, "bob", tag).await,
    )
    .await;
}

#[tokio::test]
#[should_panic(expected = "another caller's tag was accepted")]
async fn the_assertion_finds_a_tag_shared_between_people() {
    let app = marked(|| "the same for both");
    let send = async |tag| read_as(&app, "ann", tag).await;
    delivery::assert_no_changes_is_304(send, async || {}, send).await;
}

#[tokio::test]
async fn a_version_tag_answers_304_before_the_work() {
    let tag = VersionTag::new(person("ann"), &[], 7);
    // `revalidate` would also turn a 200 into a 304, so the status alone does not show that the work was skipped.
    let work = Arc::new(AtomicUsize::new(0));
    let done = work.clone();
    let app = delivery::apply(
        Router::new()
            .route(
                "/",
                get(async move |headers: HeaderMap| {
                    tag.not_modified(&headers).unwrap_or_else(|| {
                        done.fetch_add(1, Ordering::SeqCst);
                        (tag.clone(), "the work").into_response()
                    })
                }),
            )
            .route_layer(from_fn(delivery::revalidate)),
    );
    let first = read(&app, "/", &[]).await;
    assert_eq!(
        text(&first, header::CACHE_CONTROL),
        Some("private, no-cache")
    );
    let sent = text(&first, header::ETAG).expect("tag").to_owned();
    let again = read(&app, "/", &[("if-none-match", &sent)]).await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        text(&again, header::CACHE_CONTROL),
        Some("private, no-cache")
    );
    assert_eq!(work.load(Ordering::SeqCst), 1);
}

/// A body of a stated length that fails while it is read.
struct Failing;

impl HttpBody for Failing {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Poll::Ready(Some(Err(axum::Error::new("read failed"))))
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(3)
    }
}

#[tokio::test]
async fn a_body_that_fails_while_it_is_hashed_answers_500_no_store() {
    let revalidated = marked(|| Response::new(Body::new(Failing)));
    let shell = delivery::apply(
        Router::new()
            .route("/", get(async || Response::new(Body::new(Failing))))
            .route_layer(from_fn(delivery::shell)),
    );
    for app in [revalidated, shell] {
        let answer = read(&app, "/", &[]).await;
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(text(&answer, header::CACHE_CONTROL), Some("no-store"));
        assert_eq!(text(&answer, header::ETAG), None);
        assert!(!String::from_utf8_lossy(&body(answer).await).contains("read failed"));
    }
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
        let tag = text(&page, header::ETAG).expect("tag").to_owned();
        assert!(tag.starts_with("W/"), "{tag}");
        let again = read(&app, path, &[("if-none-match", &tag)]).await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(text(&again, header::CACHE_CONTROL), Some("no-cache"));
    }
}

#[tokio::test]
async fn a_new_page_with_the_old_time_and_length_is_sent() {
    let site = Site::new("same-time");
    let app = site.app();
    let page = site.0.join("index.html");
    let built = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let write = |content: &str| {
        std::fs::write(&page, content).expect("page");
        let file = std::fs::File::options().write(true).open(&page);
        file.expect("page").set_modified(built).expect("time");
    };
    write("<script src=/assets/app-1111.js>");
    let old = read(&app, "/", &[]).await;
    let tag = text(&old, header::ETAG).expect("tag").to_owned();
    // The file's time would confirm an old page, so no cache gets it.
    assert_eq!(text(&old, header::LAST_MODIFIED), None);

    write("<script src=/assets/app-2222.js>");
    let since = ("if-modified-since", "Sun, 09 Sep 2001 01:46:40 GMT");
    for asked in [vec![("if-none-match", tag.as_str())], vec![since]] {
        let new = read(&app, "/", &asked).await;
        assert_eq!(new.status(), StatusCode::OK, "{asked:?}");
        assert_eq!(body(new).await, b"<script src=/assets/app-2222.js>");
    }
}

#[tokio::test]
async fn a_part_or_a_head_of_a_page_carries_no_wrong_tag() {
    let site = Site::new("parts");
    let app = site.app();
    let part = read(&app, "/index.html", &[("range", "bytes=0-5")]).await;
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(text(&part, header::ETAG), None);
    assert_eq!(body(part).await, b"<html>");
    // The rest of a page that may have changed since: the whole page instead.
    let asked = [("range", "bytes=0-5"), ("if-range", "\"old\"")];
    let whole = read(&app, "/index.html", &asked).await;
    assert_eq!(whole.status(), StatusCode::OK);
    let head = ask(&app, Method::HEAD, "/index.html", &[]).await;
    assert_eq!(text(&head, header::CACHE_CONTROL), Some("no-cache"));
    assert_eq!(text(&head, header::ETAG), None);
}

/// A redirect and an answer to a `POST` are no errors, so only `shell` keeps them out of caches.
#[tokio::test]
async fn a_shell_redirect_error_or_post_is_no_store_and_not_tagged() {
    const OWN: (header::HeaderName, &str) = (header::CACHE_CONTROL, "public, max-age=60");
    let routes = Router::new()
        .route(
            "/moved",
            get(async || (StatusCode::FOUND, [OWN, (header::LOCATION, "/")], "x")),
        )
        .route(
            "/missing",
            get(async || (StatusCode::NOT_FOUND, [OWN], "x")),
        )
        .route("/save", post(async || ([OWN], "x")))
        .layer(from_fn(delivery::shell));
    let app = delivery::apply(routes);
    for (method, path, status) in [
        (Method::GET, "/moved", StatusCode::FOUND),
        (Method::GET, "/missing", StatusCode::NOT_FOUND),
        (Method::POST, "/save", StatusCode::OK),
    ] {
        let answer = ask(&app, method, path, &[]).await;
        assert_eq!(answer.status(), status, "{path}");
        assert_eq!(
            text(&answer, header::CACHE_CONTROL),
            Some("no-store"),
            "{path}"
        );
        assert_eq!(text(&answer, header::ETAG), None, "{path}");
    }
}

#[tokio::test]
async fn the_stricter_of_a_file_mark_and_the_handler_wins() {
    let ask_with = async |policy: &'static str, forever: bool| {
        let answer = async move || ([(header::CACHE_CONTROL, policy)], "x");
        let routes = Router::new().route("/", get(answer));
        let app = delivery::apply(if forever {
            routes.layer(from_fn(delivery::immutable))
        } else {
            routes.layer(from_fn(delivery::shell))
        });
        let response = read(&app, "/", &[]).await;
        text(&response, header::CACHE_CONTROL)
            .expect("policy")
            .to_owned()
    };
    for (own, immutable, shell) in [
        ("no-store", "no-store", "no-store"),
        (
            "no-store, no-transform",
            "no-store, no-transform",
            "no-store, no-transform",
        ),
        (
            "private, max-age=60",
            "private, max-age=60",
            "private, no-cache",
        ),
        ("no-cache", "no-cache", "no-cache"),
        ("public, max-age=60", "public, max-age=60", "no-cache"),
    ] {
        assert_eq!(ask_with(own, true).await, immutable, "immutable, {own}");
        assert_eq!(ask_with(own, false).await, shell, "shell, {own}");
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
