//! How answers travel: compression, cache headers and revalidation for an axum service, safe for signed-in data.
//!
//! [`apply`] goes around the whole router, once. Without any mark an answer is `Cache-Control: no-store`; a route or
//! a group of routes opts in to more with one of the marks, each used with `axum::middleware::from_fn`:
//!
//! | Mark | For | `Cache-Control` |
//! | --- | --- | --- |
//! | none | everything else | `no-store` |
//! | [`revalidate`] | a `GET` whose body often stays the same | `private, no-cache` and an `ETag`; `304` on a match |
//! | [`immutable`] | build files with a content hash in the name | `public, max-age=31536000, immutable` |
//! | [`shell`] | `index.html` and other unhashed files, the same for every caller | `no-cache` and an `ETag` |
//! | [`secret`] | an answer that carries a token, key or code | `no-store, no-transform`, never compressed |
//!
//! A `Cache-Control` a handler sets itself wins over the default, and a mark never loosens it: of the two, the
//! stricter rule holds. Errors (4xx, 5xx) and event streams are `no-store` whatever anybody set.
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
//! request that another site or a sibling domain started (`Sec-Fetch-Site`). That holds with or without a `Cookie`,
//! as a proxy or the network can be what signs the caller in. So files that pages of another site load are sent
//! uncompressed. A client that does not send `Sec-Fetch-Site` gets only the first rule.
//!
//! # Behind a proxy
//!
//! A proxy that compresses too finds `Content-Encoding` set and leaves the body alone. `no-transform` stops the
//! proxies that honour it; nginx's `gzip` does not, so switch it off for the routes marked [`secret`].

use std::convert::Infallible;
use std::fmt::Write as _;

use axum::Router;
use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::Request;
use axum::http::{
    Extensions, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, Version, header,
};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, IntoResponseParts, Response, ResponseParts};
use sha2::{Digest, Sha256};
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{Predicate, SizeAbove};

/// Bodies below this many bytes are not compressed: they fit one network packet either way.
pub const COMPRESS_FROM: u64 = 1024;

/// The longest body [`revalidate`] reads and hashes. A longer one, or one of unknown length, passes unchanged with
/// the default `no-store`; give it a [`VersionTag`].
pub const HASH_UP_TO: u64 = 1024 * 1024;

const NO_STORE: HeaderValue = HeaderValue::from_static("no-store");
const NO_STORE_NO_TRANSFORM: HeaderValue = HeaderValue::from_static("no-store, no-transform");
const NEVER_CHANGES: HeaderValue = HeaderValue::from_static("public, max-age=31536000, immutable");
const EVENT_STREAM: &str = "text/event-stream";
const SEC_FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");
const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");

/// Compression and the `no-store` default around every route and fallback of `router`. Call it once, last.
///
/// - Text, JSON, XML, SVG, JavaScript and WebAssembly of [`COMPRESS_FROM`] bytes or more are compressed with what the
///   client accepts (brotli or gzip); everything else, event streams included, is passed on as it comes. A service
///   that turns on `compression-zstd` in its own `tower-http` dependency of the same version gets zstd too.
/// - No request fails for its `Accept-Encoding`: a client that refuses every coding gets the plain body, not a `406`.
/// - A handler's strong `ETag` is never changed, so it works in `If-Match` at every size. An answer that has one and
///   may be stored is not compressed, as a strong tag names exact bytes.
/// - An event stream is `no-store` and gets `X-Accel-Buffering: no`, so nginx does not hold it back.
/// - An error is `no-store`, and so is an answer with `Set-Cookie` that a shared cache could store.
/// - A `private` answer that may be stored gets `Vary: cookie, authorization`.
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
/// are saved; a handler that knows a version answers with a [`VersionTag`] and saves the work too.
///
/// An `ETag` the handler set in any other way says nothing about who asked: two people's rows can both be at "v3".
/// Such an answer is passed on as it is (`no-store` by default) and never becomes a `304`. The same goes for an answer
/// whose handler said `no-store`.
pub async fn revalidate(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let asked = if_none_match(request.headers());
    let mut response = next.run(request).await;
    let headers = response.headers();
    let tag = headers.get(header::ETAG);
    let scoped =
        tag.is_some() && response.extensions().get::<VersionTag>().map(|own| &own.0) == tag;
    if !matches!(method, Method::GET | Method::HEAD)
        || response.status() != StatusCode::OK
        || has_directive(headers, "no-store")
        || is_event_stream(headers)
        || (tag.is_some() && !scoped)
    {
        return response;
    }
    let policy = checked_on_use(headers, true);
    // The body of a `HEAD` is already gone, so its hash would not be the one of the `GET`.
    if method == Method::GET && !scoped {
        response = match with_body_tag(response).await {
            Ok(tagged) => tagged,
            Err(cause) => return broken_body(&cause),
        };
        if !response.headers().contains_key(header::ETAG) {
            return response;
        }
    }
    response.headers_mut().insert(header::CACHE_CONTROL, policy);
    unless_known(response, &asked)
}

/// Marks files that never change under their name (a content hash is part of it): cached for a year.
///
/// Only a found file gets that. A miss, an error and an HTML page (a single-page app's fallback answering for a file
/// that a deploy removed) are `no-store`, or the wrong answer would stay for a year. A `Cache-Control` that the inner
/// service set stays, as every other policy is stricter than this one.
pub async fn immutable(request: Request, next: Next) -> Response {
    let read = matches!(*request.method(), Method::GET | Method::HEAD);
    let mut response = next.run(request).await;
    let found = matches!(
        response.status(),
        StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::NOT_MODIFIED
    );
    let headers = response.headers_mut();
    let page = media_type(headers).is_some_and(|kind| kind == "text/html");
    if !read || !found || page {
        forbid_storing(headers);
    } else if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, NEVER_CHANGES);
        // A file is not saved with `If-Match`; the weak tag lets it be compressed.
        weaken_tag(headers);
    }
    response
}

/// Marks `index.html` and other files without a hash in their name: stored, but checked on every use, so a deploy is
/// seen at once. For content that is the same for every caller; a page with personal data keeps the default.
///
/// The `ETag` is the hash of the body, in place of the file server's tag and `Last-Modified`: those come from the
/// file's time and size, and an image build that sets all times alike would keep an old page of the same length alive.
/// A file over [`HASH_UP_TO`] gets no tag and is sent whole each time.
pub async fn shell(mut request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let read = matches!(method, Method::GET | Method::HEAD);
    let asked = if_none_match(request.headers());
    if read {
        // The conditions are answered here: the file server would compare them with its own tag and time.
        let headers = request.headers_mut();
        for condition in [
            header::IF_NONE_MATCH,
            header::IF_MODIFIED_SINCE,
            header::IF_MATCH,
            header::IF_UNMODIFIED_SINCE,
        ] {
            headers.remove(condition);
        }
        if headers.remove(header::IF_RANGE).is_some() {
            headers.remove(header::RANGE);
        }
    }
    let mut response = next.run(request).await;
    let status = response.status();
    let headers = response.headers_mut();
    if !read || !matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
        forbid_storing(headers);
        return response;
    }
    if has_directive(headers, "no-store") {
        return response;
    }
    let policy = checked_on_use(headers, false);
    headers.insert(header::CACHE_CONTROL, policy);
    headers.remove(header::LAST_MODIFIED);
    headers.remove(header::ETAG);
    if method != Method::GET || status != StatusCode::OK {
        return response;
    }
    match with_body_tag(response).await {
        Ok(tagged) => unless_known(tagged, &asked),
        Err(cause) => broken_body(&cause),
    }
}

/// Marks answers that carry a secret (a token, a recovery code, a CSRF value): never stored, never compressed.
///
/// The `idempotency` layer does not keep them either, whichever of the two is outside.
pub async fn secret(request: Request, next: Next) -> Response {
    #[cfg(feature = "idempotency")]
    let request = {
        let mut request = request;
        request
            .extensions_mut()
            .insert(crate::idempotency::DoNotStore);
        request
    };
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, NO_STORE_NO_TRANSFORM);
    response
}

/// Whose answer a [`VersionTag`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller<'a>(Option<&'a str>);

impl<'a> Caller<'a> {
    /// Public content, the same for every caller, signed in or not. Never for an answer that depends on who asks.
    pub const PUBLIC_SAME_FOR_EVERYONE: Self = Self(None);

    /// The signed-in person by an id that no other person has. `None` for an empty or blank one: a lookup that found
    /// nobody must not end as a tag that everybody shares.
    #[must_use]
    pub fn signed_in(id: &'a str) -> Option<Self> {
        (!id.trim().is_empty()).then_some(Self(Some(id)))
    }
}

/// An `ETag` made from a version the service already knows (a row version, a change counter), so a match is answered
/// before the work is done. For a handler under [`revalidate`]; put it first in the answer, it sets the header:
///
/// ```
/// use axum::Json;
/// use axum::http::{HeaderMap, StatusCode};
/// use axum::response::{IntoResponse, Response};
/// use keel::delivery::{Caller, VersionTag};
///
/// async fn items(headers: HeaderMap) -> Response {
///     let (id, version) = ("user-1", 7); // after the permission check, from a cheap read
///     let Some(caller) = Caller::signed_in(id) else {
///         return StatusCode::UNAUTHORIZED.into_response();
///     };
///     let tag = VersionTag::new(caller, &["en"], version);
///     if let Some(fresh) = tag.not_modified(&headers) {
///         return fresh;
///     }
///     (tag, Json(vec![1, 2, 3])).into_response()
/// }
/// ```
///
/// Prefer [`VersionTag::of_view`] with [`VersionTag::or_read`]: they ask for everything the answer depends on.
///
/// Use something else when most of a long list stays the same while one row changes (answer "what changed since this
/// cursor"), or when a screen must show a change at once (an event stream that says "read again").
///
/// It is weak, so it is no use in `If-Match`; an edit needs a version of its own, in the body for example.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionTag(HeaderValue);

impl VersionTag {
    /// A tag for what `caller` sees at `version`. `scope` is everything else beside the URL that changes the body
    /// (role, language, build).
    ///
    /// Without the right [`Caller`], the next person to sign in on the same browser could be told that the previous
    /// person's stored answer is still right.
    #[must_use]
    pub fn new(caller: Caller<'_>, scope: &[&str], version: u64) -> Self {
        let mut hash = Sha256::new();
        // An empty id is refused, so the empty text is free to stand for everyone.
        let caller = caller.0.unwrap_or_default();
        for part in std::iter::once(&caller).chain(scope) {
            // The length keeps ["ab", "c"] and ["a", "bc"] apart.
            hash.update(part.len().to_le_bytes());
            hash.update(part.as_bytes());
        }
        hash.update(version.to_le_bytes());
        // Hex in quotes is always a valid header value; `*` would match nothing we send.
        Self(weak_tag(&hash.finalize()).unwrap_or(HeaderValue::from_static("W/\"\"")))
    }

    /// The `304` answer when the request's `If-None-Match` names this tag. Check the caller's permission first.
    #[must_use]
    pub fn not_modified(&self, request: &HeaderMap) -> Option<Response> {
        let policy = checked_on_use(&HeaderMap::new(), true);
        names(request.get_all(header::IF_NONE_MATCH).iter(), &self.0)
            .then(|| not_modified(self.0.clone(), policy))
    }
}

/// Everything besides the caller and the stored data that decides an answer. Each field must be filled in, so a tag
/// cannot leave one out by accident; write `""` for one that changes nothing here.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    /// The request's address with its query: the filters, the page and the sort order are part of the answer.
    pub uri: &'a Uri,
    /// What the caller may see: the role, or the list of permissions or workspaces. Losing one changes the tag.
    pub permissions: &'a str,
    /// The language the answer is written in.
    pub language: &'a str,
    /// The build of the service: a new one may write the same rows differently.
    pub build: &'a str,
    /// The version of the database schema, such as the last migration.
    pub schema: &'a str,
}

/// "No changes" before the work: a tag from a [`View`] and a version, read in one small query.
///
/// The version must change with **every** write the answer shows, or a change stays hidden until the next one:
///
/// - Good: a counter that each writer raises in its own transaction (the row lock makes the commits follow the
///   numbers), or on `PostgreSQL` the count and a hash over `xmin` and `ctid` of the rows the answer is made from.
/// - Not enough: `max(updated_at)`, also with a count. `now()` is the start of a transaction, so one that began earlier
///   and commits later changes a row and leaves the maximum as it was.
/// - An answer that also depends on the time ("3 minutes ago", "the last 24 hours") needs the time in the version, or
///   no tag.
impl VersionTag {
    /// A tag for what `caller` sees in `view` while the data is at `versions`: one text for each source the answer is
    /// made from, in a fixed order.
    #[must_use]
    pub fn of_view(caller: Caller<'_>, view: &View<'_>, versions: &[&str]) -> Self {
        let uri = view.uri.to_string();
        // The first part keeps these tags apart from those of `new`.
        let mut scope = vec!["view", &uri, view.permissions, view.language];
        scope.extend([view.build, view.schema]);
        scope.extend_from_slice(versions);
        Self::new(caller, &scope, u64::MAX)
    }

    /// The `304` when the request names this tag, else the answer of `read` with this tag on it. `read` does not run
    /// for an unchanged answer.
    ///
    /// Read the version **before** calling this, never after `read`: a write in between then costs one more full
    /// answer, while the other order would put the new tag on the old data. Check the caller's permission first.
    ///
    /// ```
    /// use axum::http::{HeaderMap, StatusCode, Uri};
    /// use axum::response::Response;
    /// use keel::delivery::{Caller, VersionTag, View};
    ///
    /// async fn items(uri: Uri, headers: HeaderMap) -> Result<Response, StatusCode> {
    ///     let (id, role, counter) = ("user-1", "member", 7); // after the permission check
    ///     let view = View {
    ///         uri: &uri,
    ///         permissions: role,
    ///         language: "en",
    ///         build: env!("CARGO_PKG_VERSION"),
    ///         schema: "12",
    ///     };
    ///     let caller = Caller::signed_in(id).ok_or(StatusCode::UNAUTHORIZED)?;
    ///     let tag = VersionTag::of_view(caller, &view, &[&counter.to_string()]);
    ///     tag.or_read(&headers, async || Ok("the slow query")).await
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// What `read` returns.
    pub async fn or_read<R, E>(
        self,
        request: &HeaderMap,
        read: impl AsyncFnOnce() -> Result<R, E>,
    ) -> Result<Response, E>
    where
        R: IntoResponse,
    {
        match self.not_modified(request) {
            Some(fresh) => Ok(fresh),
            None => Ok((self, read().await?).into_response()),
        }
    }
}

impl IntoResponseParts for VersionTag {
    type Error = Infallible;

    /// Sets the `ETag`, and tells [`revalidate`] that this one depends on the caller.
    fn into_response_parts(self, mut parts: ResponseParts) -> Result<ResponseParts, Self::Error> {
        parts.headers_mut().insert(header::ETAG, self.0.clone());
        parts.extensions_mut().insert(self);
        Ok(parts)
    }
}

/// Fails when a read does not say "no changes" correctly; for the tests of a service.
///
/// `read` sends the same `GET` through the real router with this `If-None-Match`, `write` changes one thing the answer
/// shows, and `other` sends the `GET` as another person, or with other permissions. It works for [`revalidate`] and
/// for a [`VersionTag`]. Call it once for each kind of write the answer depends on: a write that the version misses
/// is a change nobody sees.
///
/// # Panics
///
/// When the first answer is not a `200` with an `ETag`, when the unchanged second one is not an empty `304`, when the
/// read after the write is not a `200` with another tag, or when `other` gets a `304` for a tag that is not theirs.
pub async fn assert_no_changes_is_304(
    read: impl AsyncFn(Option<HeaderValue>) -> Response,
    write: impl AsyncFnOnce(),
    other: impl AsyncFn(Option<HeaderValue>) -> Response,
) {
    let first = read(None).await;
    assert_eq!(first.status(), StatusCode::OK, "the first read failed");
    let tag = first.headers().get(header::ETAG).cloned();
    assert!(tag.is_some(), "the first answer has no ETag");

    let again = read(tag.clone()).await;
    assert_eq!(
        again.status(),
        StatusCode::NOT_MODIFIED,
        "the unchanged second read"
    );
    let body = to_bytes(again.into_body(), 0).await;
    assert!(body.is_ok(), "the 304 has a body");

    let theirs = other(tag.clone()).await;
    assert_ne!(
        theirs.status(),
        StatusCode::NOT_MODIFIED,
        "another caller's tag was accepted"
    );

    write().await;
    let after = read(tag.clone()).await;
    assert_eq!(after.status(), StatusCode::OK, "the write stayed hidden");
    let new = after.headers().get(header::ETAG);
    assert_ne!(new, tag.as_ref(), "the tag is the same after the write");
}

/// The request's `If-None-Match` values, kept for after the handler took the request.
fn if_none_match(headers: &HeaderMap) -> Vec<HeaderValue> {
    let asked = headers.get_all(header::IF_NONE_MATCH);
    asked.iter().cloned().collect()
}

/// `response` with the hash of its body as `ETag`, or unchanged when the body is over [`HASH_UP_TO`] or of unknown
/// length.
async fn with_body_tag(response: Response) -> Result<Response, axum::Error> {
    let stated = response.headers().get(header::CONTENT_LENGTH);
    let stated = stated.and_then(|length| length.to_str().ok()?.parse().ok());
    let length = response.body().size_hint().exact().or(stated);
    if length.is_none_or(|length: u64| length > HASH_UP_TO) {
        return Ok(response);
    }
    let (mut parts, body) = response.into_parts();
    let limit = usize::try_from(HASH_UP_TO).unwrap_or(usize::MAX);
    let bytes = to_bytes(body, limit).await?;
    if let Some(tag) = weak_tag(&Sha256::digest(&bytes)) {
        parts.headers.insert(header::ETAG, tag);
    }
    Ok(Response::from_parts(parts, Body::from(bytes)))
}

fn broken_body(cause: &axum::Error) -> Response {
    tracing::error!(%cause, "the body of an answer failed while it was hashed");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// `response`, or its `304` when `asked` names its tag.
fn unless_known(response: Response, asked: &[HeaderValue]) -> Response {
    let headers = response.headers();
    let (Some(tag), Some(policy)) = (
        headers.get(header::ETAG),
        headers.get(header::CACHE_CONTROL),
    ) else {
        return response;
    };
    if !names(asked.iter(), tag) {
        return response;
    }
    let mut fresh = not_modified(tag.clone(), policy.clone());
    // A 304 updates the stored answer's headers, so the cookies and the rest of the policy go with it.
    for (name, value) in headers {
        if name == header::SET_COOKIE || name == header::VARY {
            fresh.headers_mut().append(name, value.clone());
        }
    }
    fresh
}

fn not_modified(tag: HeaderValue, policy: HeaderValue) -> Response {
    (
        StatusCode::NOT_MODIFIED,
        [
            (header::ETAG, tag),
            (header::CACHE_CONTROL, policy),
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
    if started_elsewhere(request.headers()) {
        request.headers_mut().remove(header::ACCEPT_ENCODING);
    } else {
        allow_plain(request.headers_mut());
    }
    let mut response = next.run(request).await;
    let status = response.status();
    let headers = response.headers_mut();
    let events = is_event_stream(headers);
    if events
        || status.is_client_error()
        || status.is_server_error()
        || !headers.contains_key(header::CACHE_CONTROL)
        || (headers.contains_key(header::SET_COOKIE) && !has_directive(headers, "private"))
    {
        forbid_storing(headers);
    }
    if events {
        headers
            .entry(X_ACCEL_BUFFERING)
            .or_insert(HeaderValue::from_static("no"));
    }
    if has_directive(headers, "private") && !has_directive(headers, "no-store") {
        vary_on(headers, &header::COOKIE);
        vary_on(headers, &header::AUTHORIZATION);
    }
    response
}

/// Did another site, or a sibling domain, make the browser send this request?
fn started_elsewhere(headers: &HeaderMap) -> bool {
    headers
        .get(SEC_FETCH_SITE)
        .and_then(|site| site.to_str().ok())
        .is_some_and(|site| {
            site.eq_ignore_ascii_case("cross-site") || site.eq_ignore_ascii_case("same-site")
        })
}

/// Makes the plain body acceptable as the last choice. Without it, tower-http turns the answer to a request such as
/// `identity;q=0` into a `406` after the handler already did its work.
fn allow_plain(headers: &mut HeaderMap) {
    if !headers.contains_key(header::ACCEPT_ENCODING) {
        return;
    }
    let mut list = String::new();
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        for one in value.to_str().unwrap_or_default().split(',') {
            if !refuses_plain(one) {
                list.push_str(one);
                list.push(',');
            }
        }
    }
    list.push_str("identity;q=0.001");
    if let Ok(list) = HeaderValue::from_str(&list) {
        headers.insert(header::ACCEPT_ENCODING, list);
    }
}

/// Is this item of an `Accept-Encoding` list `identity` with a weight of zero?
fn refuses_plain(item: &str) -> bool {
    let Some((coding, weight)) = item.split_once(';') else {
        return false;
    };
    let zero = weight
        .split_once('=')
        .is_some_and(|(_, weight)| weight.trim().chars().all(|c| matches!(c, '0' | '.')));
    coding.trim().eq_ignore_ascii_case("identity") && zero
}

/// The compression predicate: a known text type that nobody marked `no-transform`, without a strong tag that a cache
/// could keep. A list of what shrinks, so a new binary or streaming type is passed on by default.
fn shrinks(_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions) -> bool {
    let strong = headers
        .get(header::ETAG)
        .is_some_and(|tag| !tag.as_bytes().starts_with(b"W/"));
    // No policy yet means `no-store`, which `defaults` adds after this step.
    let stored = headers.contains_key(header::CACHE_CONTROL) && !has_directive(headers, "no-store");
    if has_directive(headers, "no-transform") || (strong && stored) {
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

/// "Ask before each use", with what the answer already says about `private` and `no-transform`.
fn checked_on_use(headers: &HeaderMap, private: bool) -> HeaderValue {
    HeaderValue::from_static(
        match (
            private || has_directive(headers, "private"),
            has_directive(headers, "no-transform"),
        ) {
            (true, true) => "private, no-cache, no-transform",
            (true, false) => "private, no-cache",
            (false, true) => "no-cache, no-transform",
            (false, false) => "no-cache",
        },
    )
}

/// `no-store`, keeping a `no-transform` that is already there.
fn forbid_storing(headers: &mut HeaderMap) {
    if has_directive(headers, "no-store") {
        return;
    }
    let policy = if has_directive(headers, "no-transform") {
        NO_STORE_NO_TRANSFORM
    } else {
        NO_STORE
    };
    headers.insert(header::CACHE_CONTROL, policy);
}

fn weaken_tag(headers: &mut HeaderMap) {
    let weak = headers
        .get(header::ETAG)
        .and_then(|tag| tag.to_str().ok())
        .filter(|tag| !tag.starts_with("W/"))
        .and_then(|tag| HeaderValue::from_str(&format!("W/{tag}")).ok());
    if let Some(weak) = weak {
        headers.insert(header::ETAG, weak);
    }
}

/// Adds `name` to `Vary` unless it is there.
fn vary_on(headers: &mut HeaderMap, name: &HeaderName) {
    let listed = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|one| one.trim() == "*" || one.trim().eq_ignore_ascii_case(name.as_str()));
    if !listed {
        headers.append(header::VARY, HeaderValue::from(name.clone()));
    }
}
