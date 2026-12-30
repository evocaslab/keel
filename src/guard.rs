//! Request guards for axum services: a CSRF / Origin check for state-changing requests, the
//! security response headers and a `Host` allow-list.
//!
//! Both are plain config structs used with `axum::middleware::from_fn_with_state`:
//!
//! ```ignore
//! let app = Router::new()
//!     .route("/api/items", post(create))
//!     .layer(from_fn_with_state(SecurityHeaders::new(), guard::security_headers))
//!     .layer(from_fn_with_state(
//!         CsrfGuard::new().require_header("x-requested-with", "keel"),
//!         guard::csrf,
//!     ));
//! ```

use axum::extract::{Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;

/// The error code of a rejected request.
pub const CSRF_REJECTED: &str = "csrf_rejected";

/// The error code of a request whose `Host` is not allowed.
pub const HOST_NOT_ALLOWED: &str = "host_not_allowed";

/// The default `Content-Security-Policy`: nothing but same-origin, no framing, no plugins.
pub const DEFAULT_CSP: &str = "default-src 'self'; base-uri 'self'; object-src 'none'; form-action 'self'; frame-ancestors 'none'";

const SEC_FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");

/// The CSRF / Origin guard: configuration for [`csrf`].
///
/// Only unsafe methods (anything but GET, HEAD, OPTIONS) are checked. A request is rejected when:
///
/// - a required header is configured and missing or different, or
/// - `Sec-Fetch-Site` is `cross-site` or `same-site`, or
/// - `Origin` is present and its host differs from `Host` (the URL authority on HTTP/2; the scheme is ignored; `null` never matches) and it is not
///   one of [`CsrfGuard::allow_origins`], or
/// - there is no `Origin`, no required header configured and `Sec-Fetch-Site` is not `same-origin` or `none`.
#[derive(Debug, Clone, Default)]
pub struct CsrfGuard {
    header: Option<(HeaderName, HeaderValue)>,
    /// Extra accepted origins, lowercased, without a trailing slash.
    origins: Vec<String>,
}

impl CsrfGuard {
    /// An Origin / `Sec-Fetch-Site` check without a required header.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Also require `name: value` on every unsafe request (a browser form or cross-origin fetch cannot set it
    /// without a CORS preflight).
    ///
    /// # Panics
    ///
    /// When `name` or `value` is not a valid header name or value; this is start-up configuration.
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "documented panic: invalid header is start-up configuration"
    )]
    pub fn require_header(mut self, name: &str, value: &str) -> Self {
        self.header = Some((
            HeaderName::from_bytes(name.as_bytes()).expect("valid CSRF header name"),
            HeaderValue::from_str(value).expect("valid CSRF header value"),
        ));
        self
    }

    /// Also accept these origins (scheme, host and port, e.g. `https://app.example.com`, compared
    /// case-insensitively), for a service behind a proxy that rewrites `Host`. Default: none, so only
    /// `Origin` = `Host` passes. A foreign origin and `Sec-Fetch-Site: cross-site` are still refused.
    #[must_use]
    pub fn allow_origins<I, S>(mut self, origins: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.origins.extend(
            origins
                .into_iter()
                .map(|o| o.as_ref().trim_end_matches('/').to_ascii_lowercase()),
        );
        self
    }

    /// `Ok` when the request may pass, the rejection text otherwise. `authority` is the one of the request URI
    /// (`:authority` on HTTP/2), used when there is no `Host` header.
    fn check(
        &self,
        method: &Method,
        headers: &HeaderMap,
        authority: Option<&str>,
    ) -> Result<(), &'static str> {
        if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
            return Ok(());
        }
        if let Some((name, value)) = &self.header
            && headers.get(name) != Some(value)
        {
            return Err("missing or wrong CSRF header");
        }
        let fetch_site = headers
            .get(&SEC_FETCH_SITE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase);
        if matches!(fetch_site.as_deref(), Some("cross-site" | "same-site")) {
            return Err("cross-site request");
        }
        match headers.get(header::ORIGIN) {
            Some(origin) => {
                if origin.to_str().is_ok_and(|o| {
                    same_host(o, host_of(headers, authority))
                        || self
                            .origins
                            .iter()
                            .any(|allowed| allowed.eq_ignore_ascii_case(o.trim_end_matches('/')))
                }) {
                    Ok(())
                } else {
                    Err("cross-origin request")
                }
            }
            None if self.header.is_some() => Ok(()),
            None if matches!(fetch_site.as_deref(), Some("same-origin" | "none")) => Ok(()),
            None => Err("no Origin and no CSRF header"),
        }
    }
}

/// The host of a request: the `Host` header, or the URI authority (HTTP/2 sends `:authority` and no `Host`).
fn host_of<'a>(headers: &'a HeaderMap, authority: Option<&'a str>) -> Option<&'a str> {
    headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or(authority)
}

/// Does `origin` name the same host (and port) as `host`, ignoring the scheme?
fn same_host(origin: &str, host: Option<&str>) -> bool {
    let Some((_, rest)) = origin.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && host.is_some_and(|host| host.eq_ignore_ascii_case(authority))
}

/// The middleware for [`CsrfGuard`]: answers `403 csrf_rejected` ([`ApiError`] body) for a forbidden request.
pub async fn csrf(State(guard): State<CsrfGuard>, request: Request, next: Next) -> Response {
    let authority = request.uri().authority().map(Authority::as_str);
    match guard.check(request.method(), request.headers(), authority) {
        Ok(()) => next.run(request).await,
        Err(why) => {
            tracing::warn!(path = request.uri().path(), why, "csrf_rejected");
            ApiError::new(StatusCode::FORBIDDEN, CSRF_REJECTED, why).into_response()
        }
    }
}

/// The security response headers: configuration for [`security_headers`].
///
/// Always (unless the response already has it): `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
/// `Referrer-Policy` and `Content-Security-Policy`. `Strict-Transport-Security` only when enabled with
/// [`SecurityHeaders::with_hsts`] (TLS usually ends at a proxy, which then owns it).
#[derive(Debug, Clone)]
pub struct SecurityHeaders {
    referrer_policy: HeaderValue,
    csp: HeaderValue,
    hsts: Option<HeaderValue>,
}

impl Default for SecurityHeaders {
    fn default() -> Self {
        Self {
            referrer_policy: HeaderValue::from_static("no-referrer"),
            csp: HeaderValue::from_static(DEFAULT_CSP),
            hsts: None,
        }
    }
}

impl SecurityHeaders {
    /// Strict defaults: `Referrer-Policy: no-referrer`, [`DEFAULT_CSP`], no HSTS.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Another `Referrer-Policy` value.
    #[must_use]
    pub fn with_referrer_policy(mut self, value: HeaderValue) -> Self {
        self.referrer_policy = value;
        self
    }

    /// Another `Content-Security-Policy` value.
    #[must_use]
    pub fn with_csp(mut self, value: HeaderValue) -> Self {
        self.csp = value;
        self
    }

    /// Send `Strict-Transport-Security: max-age=<secs>; includeSubDomains`.
    #[must_use]
    pub fn with_hsts(mut self, max_age_secs: u64) -> Self {
        self.hsts =
            HeaderValue::from_str(&format!("max-age={max_age_secs}; includeSubDomains")).ok();
        self
    }
}

/// The middleware for [`SecurityHeaders`]: adds each header only when the response does not set it.
pub async fn security_headers(
    State(config): State<SecurityHeaders>,
    request: Request,
    next: Next,
) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let mut set = |name: HeaderName, value: &HeaderValue| {
        if !headers.contains_key(&name) {
            headers.insert(name, value.clone());
        }
    };
    set(
        header::X_CONTENT_TYPE_OPTIONS,
        &HeaderValue::from_static("nosniff"),
    );
    set(header::X_FRAME_OPTIONS, &HeaderValue::from_static("DENY"));
    set(header::REFERRER_POLICY, &config.referrer_policy);
    set(header::CONTENT_SECURITY_POLICY, &config.csp);
    if let Some(hsts) = &config.hsts {
        set(header::STRICT_TRANSPORT_SECURITY, hsts);
    }
    response
}

/// The `Host` allow-list: configuration for [`allowed_hosts`].
///
/// Hosts are compared case-insensitively against the `Host` header (the URL authority on HTTP/2). The port is part
/// of the comparison unless [`AllowedHosts::ignore_port`] is set. An empty list allows any host. A request without
/// a host is refused when the list is not empty.
#[derive(Debug, Clone)]
pub struct AllowedHosts {
    hosts: Vec<String>,
    ignore_port: bool,
    status: StatusCode,
}

impl AllowedHosts {
    /// An allow-list; entries are trimmed and lowercased. Rejects with `421 Misdirected Request` by default.
    #[must_use]
    pub fn new<I, S>(hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            hosts: hosts
                .into_iter()
                .map(|h| h.as_ref().trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect(),
            ignore_port: false,
            status: StatusCode::MISDIRECTED_REQUEST,
        }
    }

    /// Compare host names only: `example.com:8080` matches an entry `example.com`, and an entry with a port
    /// matches on its name alone.
    #[must_use]
    pub fn ignore_port(mut self) -> Self {
        self.ignore_port = true;
        self.hosts = self
            .hosts
            .iter()
            .map(|h| strip_port(h).to_owned())
            .collect();
        self
    }

    /// Answer with `status` instead of 421 (some deployments expect 400).
    #[must_use]
    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// Does the list allow `host` (a `Host` header value)?
    #[must_use]
    pub fn allows(&self, host: &str) -> bool {
        if self.hosts.is_empty() {
            return true;
        }
        let host = host.trim().to_ascii_lowercase();
        let host = if self.ignore_port {
            strip_port(&host)
        } else {
            &host
        };
        self.hosts.iter().any(|allowed| allowed == host)
    }
}

/// `host:8080` to `host`; a bracketed IPv6 literal keeps its brackets.
fn strip_port(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

/// The middleware for [`AllowedHosts`]: answers `421 host_not_allowed` ([`ApiError`] body) for another host.
pub async fn allowed_hosts(
    State(config): State<AllowedHosts>,
    request: Request,
    next: Next,
) -> Response {
    let authority = request.uri().authority().map(Authority::as_str);
    let host = host_of(request.headers(), authority)
        .unwrap_or_default()
        .to_owned();
    if config.allows(&host) {
        return next.run(request).await;
    }
    // The host is client-controlled: log a bounded prefix only.
    let shown: String = host.chars().take(100).collect();
    tracing::warn!(
        host = shown,
        path = request.uri().path(),
        "host_not_allowed"
    );
    ApiError::new(config.status, HOST_NOT_ALLOWED, "host not allowed").into_response()
}
