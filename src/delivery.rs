//! How answers travel: compression, cache headers and revalidation for an axum service, safe for signed-in data.
//!
//! [`apply`] goes around the whole router, once. Without any mark an answer is `Cache-Control: no-store`; a route or
//! a group of routes opts in to more with one of the marks, each used with `axum::middleware::from_fn`:
//!
//! | Mark | For | `Cache-Control` |
//! | --- | --- | --- |
//! | none | everything else, errors included | `no-store` |
//! | [`revalidate`] | a `GET` whose body often stays the same | `private, no-cache` and an `ETag`; `304` on a match |
//! | [`immutable`] | build files with a content hash in the name | `public, max-age=31536000, immutable` |
//! | [`shell`] | `index.html` and other unhashed files, the same for every caller | `no-cache` |
//! | [`secret`] | an answer that carries a token, key or code | `no-store, no-transform`, never compressed |
//!
//! A `Cache-Control` a handler sets itself wins over the default.
//!
//! ```
//! use axum::body::Body;
//! use axum::http::{Request, StatusCode, header};
//! use axum::middleware::from_fn;
//! use axum::{Router, routing::get};
//! use keel::delivery;
//! use tower::ServiceExt;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let reads = Router::new()
//!     .route("/api/items", get(|| async { "[1,2,3]" }))
//!     .route_layer(from_fn(delivery::revalidate));
//! let app = delivery::apply(
//!     Router::new()
//!         .route("/api/me", get(|| async { "private" }))
//!         .merge(reads),
//! );
//!
//! let ask = |path: &str| Request::get(path).body(Body::empty()).unwrap();
//! let me = app.clone().oneshot(ask("/api/me")).await.unwrap();
//! assert_eq!(me.headers()[header::CACHE_CONTROL], "no-store");
//!
//! let first = app.clone().oneshot(ask("/api/items")).await.unwrap();
//! let mut again = ask("/api/items");
//! again
//!     .headers_mut()
//!     .insert(header::IF_NONE_MATCH, first.headers()[header::ETAG].clone());
//! assert_eq!(app.oneshot(again).await.unwrap().status(), StatusCode::NOT_MODIFIED);
//! # }
//! ```
//!
//! With files (tower-http's `ServeDir` and `ServeFile` keep doing the serving):
//!
//! ```ignore
//! let hashed = Router::new()
//!     .nest_service("/assets", ServeDir::new("dist/assets"))
//!     .layer(from_fn(delivery::immutable));
//! let pages = Router::new()
//!     .fallback_service(ServeDir::new("dist").fallback(ServeFile::new("dist/index.html")))
//!     .layer(from_fn(delivery::shell));
//! let app = delivery::apply(api.merge(hashed).merge(pages));
//! ```
//!
//! # Compression and secrets
//!
//! A compressed body that holds a secret next to text an attacker chooses can leak the secret through its size
//! (BREACH). Two rules cover it: [`secret`] keeps an answer uncompressed, and [`apply`] compresses nothing for a
//! request with a `Cookie` or `Authorization` header that another site or a sibling domain started
//! (`Sec-Fetch-Site`). A client that does not send `Sec-Fetch-Site` gets only the first rule.
//!
//! # Behind a proxy
//!
//! A proxy that compresses too finds `Content-Encoding` set and leaves the body alone. `no-transform` stops the
//! proxies that honour it; nginx's `gzip` does not, so switch it off for the routes marked [`secret`].

use std::fmt::Write as _;

use axum::Router;
use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::Request;
use axum::http::{
    Extensions, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version, header,
};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{Predicate, SizeAbove};

/// Bodies below this many bytes are not compressed: they fit one network packet either way.
pub const COMPRESS_FROM: u64 = 1024;

/// The longest body [`revalidate`] reads and hashes. A longer one, or one of unknown length, passes unchanged with
/// the default `no-store`; give it a [`VersionTag`].
pub const HASH_UP_TO: u64 = 1024 * 1024;

const NO_STORE: HeaderValue = HeaderValue::from_static("no-store");
const NO_CACHE: HeaderValue = HeaderValue::from_static("no-cache");
const PRIVATE_NO_CACHE: HeaderValue = HeaderValue::from_static("private, no-cache");
const NEVER_CHANGES: HeaderValue = HeaderValue::from_static("public, max-age=31536000, immutable");
const NO_STORE_NO_TRANSFORM: HeaderValue = HeaderValue::from_static("no-store, no-transform");
const EVENT_STREAM: &str = "text/event-stream";
const SEC_FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");
const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");

/// Compression and the `no-store` default around every route and fallback of `router`. Call it once, last.
///
/// - Text, JSON, XML, SVG, JavaScript and WebAssembly of [`COMPRESS_FROM`] bytes or more are compressed with what the
///   client accepts (brotli or gzip); everything else, event streams included, is passed on as it comes. A service
///   that turns on `compression-zstd` in its own `tower-http` dependency of the same version gets zstd too.
/// - An event stream also gets `X-Accel-Buffering: no`, so nginx does not hold it back.
/// - An answer with `Set-Cookie` that a shared cache could store becomes `no-store`.
/// - The strong `ETag` of a compressed answer that may be stored becomes weak, as its bytes are no longer the ones
///   the tag named. The tag of a `no-store` answer stays, for a client that sends it back in `If-Match`.
pub fn apply<S>(router: Router<S>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router
        .layer(CompressionLayer::new().compress_when(SizeAbove::new(COMPRESS_FROM).and(shrinks)))
        .layer(from_fn(defaults))
}

/// Marks reads whose answer often stays the same: `private, no-cache`, an `ETag` and `304` on a match.
///
/// Only a `200` to a `GET` is tagged. The tag is the hash of the body, so the handler still runs and only the bytes
/// are saved; a handler that knows a version sets a [`VersionTag`] and saves the work too. A handler's own `ETag` is
/// kept, and an answer whose handler said `no-store` is left alone.
pub async fn revalidate(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let asked = request.headers().get_all(header::IF_NONE_MATCH);
    let asked: Vec<HeaderValue> = asked.iter().cloned().collect();
    let mut response = next.run(request).await;
    if response.status() != StatusCode::OK
        || has_directive(response.headers(), "no-store")
        || is_event_stream(response.headers())
    {
        return response;
    }
    if method == Method::HEAD {
        // The body is already gone, so its hash would not be the one of the `GET`.
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, PRIVATE_NO_CACHE);
        return response;
    }
    if method != Method::GET {
        return response;
    }
    if !response.headers().contains_key(header::ETAG) {
        let known = response.body().size_hint().exact();
        let Some(length) = known.filter(|length| *length <= HASH_UP_TO) else {
            return response;
        };
        let (mut parts, body) = response.into_parts();
        let limit = usize::try_from(length).unwrap_or(usize::MAX);
        let bytes = match to_bytes(body, limit).await {
            Ok(bytes) => bytes,
            Err(cause) => {
                tracing::error!(%cause, "the body of a revalidated answer failed");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        };
        if let Some(tag) = weak_tag(&Sha256::digest(&bytes)) {
            parts.headers.insert(header::ETAG, tag);
        }
        response = Response::from_parts(parts, Body::from(bytes));
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, PRIVATE_NO_CACHE);
    match response.headers().get(header::ETAG) {
        Some(tag) if names(asked.iter(), tag) => {
            let mut fresh = not_modified(tag.clone());
            // A 304 updates the stored answer's headers, so the cookies and the rest of the policy go with it.
            for (name, value) in response.headers() {
                if name == header::SET_COOKIE || name == header::VARY {
                    fresh.headers_mut().append(name, value.clone());
                }
            }
            fresh
        }
        _ => response,
    }
}

/// Marks files that never change under their name (a content hash is part of it): cached for a year.
///
/// Only a found file gets that. A miss, an error and an HTML page (a single-page app's fallback answering for a file
/// that a deploy removed) are `no-store`, or the wrong answer would stay for a year.
pub async fn immutable(request: Request, next: Next) -> Response {
    file(NEVER_CHANGES, false, request, next).await
}

/// Marks `index.html` and other files without a hash in their name: stored, but checked on every use, so a deploy is
/// seen at once. For content that is the same for every caller; a page with personal data keeps the default.
pub async fn shell(request: Request, next: Next) -> Response {
    file(NO_CACHE, true, request, next).await
}

async fn file(policy: HeaderValue, html: bool, request: Request, next: Next) -> Response {
    let read = matches!(*request.method(), Method::GET | Method::HEAD);
    let mut response = next.run(request).await;
    let found = matches!(
        response.status(),
        StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::NOT_MODIFIED
    );
    let page = media_type(response.headers()).is_some_and(|kind| kind == "text/html");
    let policy = if read && found && (html || !page) {
        policy
    } else {
        NO_STORE
    };
    response.headers_mut().insert(header::CACHE_CONTROL, policy);
    response
}

/// Marks answers that carry a secret (a token, a recovery code, a CSRF value): never stored, never compressed.
pub async fn secret(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, NO_STORE_NO_TRANSFORM);
    response
}

/// An `ETag` made from a version the service already knows (a row version, a change counter), so a match is answered
/// before the work is done. For a handler under [`revalidate`]:
///
/// ```
/// use axum::Json;
/// use axum::http::{HeaderMap, header};
/// use axum::response::{IntoResponse, Response};
/// use keel::delivery::VersionTag;
///
/// async fn items(headers: HeaderMap) -> Response {
///     let (caller, version) = ("user-1", 7); // after the permission check, from a cheap read
///     let tag = VersionTag::new(&[caller, "en"], version);
///     if let Some(fresh) = tag.not_modified(&headers) {
///         return fresh;
///     }
///     ([(header::ETAG, tag.value())], Json(vec![1, 2, 3])).into_response()
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionTag(HeaderValue);

impl VersionTag {
    /// A tag for `version` within `scope`: everything beside the URL and the version that changes the body, the
    /// caller first (then role, language, build). Without the caller, the next person to sign in on the same
    /// browser could be told that the previous person's stored answer is still right.
    #[must_use]
    pub fn new(scope: &[&str], version: u64) -> Self {
        let mut hash = Sha256::new();
        for part in scope {
            // The length keeps ["ab", "c"] and ["a", "bc"] apart.
            hash.update(part.len().to_le_bytes());
            hash.update(part.as_bytes());
        }
        hash.update(version.to_le_bytes());
        // Hex in quotes is always a valid header value; `*` would match nothing we send.
        Self(weak_tag(&hash.finalize()).unwrap_or(HeaderValue::from_static("W/\"\"")))
    }

    /// The `ETag` header value.
    #[must_use]
    pub fn value(&self) -> HeaderValue {
        self.0.clone()
    }

    /// The `304` answer when the request's `If-None-Match` names this tag. Check the caller's permission first.
    #[must_use]
    pub fn not_modified(&self, request: &HeaderMap) -> Option<Response> {
        names(request.get_all(header::IF_NONE_MATCH).iter(), &self.0)
            .then(|| not_modified(self.value()))
    }
}

fn not_modified(tag: HeaderValue) -> Response {
    (
        StatusCode::NOT_MODIFIED,
        [
            (header::ETAG, tag),
            (header::CACHE_CONTROL, PRIVATE_NO_CACHE),
            // What the `200` says once `apply` compressed it.
            (header::VARY, HeaderValue::from_static("accept-encoding")),
        ],
    )
        .into_response()
}

/// `W/"<32 hex digits>"`: weak, because compression changes the bytes and not the meaning.
fn weak_tag(digest: &[u8]) -> Option<HeaderValue> {
    let mut tag = String::from("W/\"");
    for byte in digest.iter().take(16) {
        write!(tag, "{byte:02x}").ok()?;
    }
    tag.push('"');
    HeaderValue::from_str(&tag).ok()
}

/// Does an `If-None-Match` list name `tag` (weak comparison, RFC 9110 section 13.1.2)?
fn names<'a>(mut asked: impl Iterator<Item = &'a HeaderValue>, tag: &HeaderValue) -> bool {
    let Ok(tag) = tag.to_str() else {
        return false;
    };
    let tag = tag.trim_start_matches("W/");
    asked.any(|list| {
        list.to_str().is_ok_and(|list| {
            list.split(',')
                .map(str::trim)
                .any(|one| one == "*" || one.trim_start_matches("W/") == tag)
        })
    })
}

/// The outermost step: what the request may ask for, and the headers no inner layer decided.
async fn defaults(mut request: Request, next: Next) -> Response {
    if started_elsewhere_with_credentials(request.headers()) {
        request.headers_mut().remove(header::ACCEPT_ENCODING);
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let shared_may_store =
        !has_directive(headers, "private") && !has_directive(headers, "no-store");
    if !headers.contains_key(header::CACHE_CONTROL)
        || (headers.contains_key(header::SET_COOKIE) && shared_may_store)
    {
        headers.insert(header::CACHE_CONTROL, NO_STORE);
    }
    if is_event_stream(headers) {
        headers
            .entry(X_ACCEL_BUFFERING)
            .or_insert(HeaderValue::from_static("no"));
    }
    if headers.contains_key(header::CONTENT_ENCODING) && !has_directive(headers, "no-store") {
        let weak = headers
            .get(header::ETAG)
            .and_then(|tag| tag.to_str().ok())
            .filter(|tag| !tag.starts_with("W/"))
            .and_then(|tag| HeaderValue::from_str(&format!("W/{tag}")).ok());
        if let Some(weak) = weak {
            headers.insert(header::ETAG, weak);
        }
    }
    response
}

/// Did another site, or a sibling domain, make the browser send this request with the user's credentials?
fn started_elsewhere_with_credentials(headers: &HeaderMap) -> bool {
    let elsewhere = headers
        .get(SEC_FETCH_SITE)
        .and_then(|site| site.to_str().ok())
        .is_some_and(|site| {
            site.eq_ignore_ascii_case("cross-site") || site.eq_ignore_ascii_case("same-site")
        });
    elsewhere
        && (headers.contains_key(header::COOKIE) || headers.contains_key(header::AUTHORIZATION))
}

/// The compression predicate: a known text type that nobody marked `no-transform`. A list of what shrinks, so a new
/// binary or streaming type is passed on by default.
fn shrinks(_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions) -> bool {
    if has_directive(headers, "no-transform") {
        return false;
    }
    media_type(headers).is_some_and(|kind| {
        (kind.starts_with("text/") && kind != EVENT_STREAM)
            || kind.ends_with("+json")
            || kind.ends_with("+xml")
            || matches!(
                kind.as_str(),
                "application/json"
                    | "application/javascript"
                    | "application/xml"
                    | "application/wasm"
            )
    })
}

fn is_event_stream(headers: &HeaderMap) -> bool {
    media_type(headers).is_some_and(|kind| kind == EVENT_STREAM)
}

/// The `Content-Type` without its parameters, in lower case.
fn media_type(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let kind = value.split(';').next()?.trim();
    Some(kind.to_ascii_lowercase())
}

/// Does any `Cache-Control` header hold `directive`?
fn has_directive(headers: &HeaderMap, directive: &str) -> bool {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|one| {
            one.split('=')
                .next()
                .is_some_and(|name| name.trim().eq_ignore_ascii_case(directive))
        })
}
