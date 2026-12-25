//! Proxy-terminated identity verification, header stripping, and the Tailscale Serve provider.
//!
//! Services behind an authenticating reverse proxy (Tailscale Serve, Cloudflare Access, oauth2-proxy)
//! must never trust raw identity headers unless the request arrived over a verified channel, and must
//! strip every spoofable identity header before downstream handlers or untrusted providers read them.
//!
//! ```ignore
//! use std::net::SocketAddr;
//! use keel::proxy_identity::{ProxyIdentityLayer, StripIdentityHeadersLayer, TailscaleServe};
//!
//! let listen: SocketAddr = "127.0.0.1:8080".parse().unwrap();
//! let app = Router::new()
//!     .route("/me", get(me))
//!     .layer(ProxyIdentityLayer::new(TailscaleServe::from_listen_addr(listen)));
//! ```

use std::net::SocketAddr;
use std::sync::Arc;
use std::task::{Context, Poll};

#[cfg(feature = "cloudflare-access")]
mod cloudflare;
#[cfg(feature = "cloudflare-access")]
pub use cloudflare::{
    CF_ACCESS_JWT_ASSERTION, CloudflareAccess, CloudflareAccessConfig, HttpJwks, JwksSource,
};

use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderName, Request};
use tower::{Layer, Service};

/// Tailscale Serve header carrying the authenticated user's login name.
pub const TAILSCALE_USER_LOGIN: HeaderName = HeaderName::from_static("tailscale-user-login");
/// Tailscale Serve header carrying the authenticated user's display name.
pub const TAILSCALE_USER_NAME: HeaderName = HeaderName::from_static("tailscale-user-name");
/// Tailscale Serve header carrying the authenticated user's profile picture URL.
pub const TAILSCALE_USER_PROFILE_PIC: HeaderName =
    HeaderName::from_static("tailscale-user-profile-pic");
/// Tailscale Serve header carrying metadata about the injected identity headers.
pub const TAILSCALE_HEADERS_INFO: HeaderName = HeaderName::from_static("tailscale-headers-info");

/// Every spoofable proxy-identity header stripped by [`StripIdentityHeadersLayer`] and
/// [`ProxyIdentityLayer`].
pub const SPOOFABLE_IDENTITY_HEADERS: &[&str] = &[
    "tailscale-user-login",
    "tailscale-user-name",
    "tailscale-user-profile-pic",
    "tailscale-headers-info",
    "cf-access-jwt-assertion",
    "cf-access-authenticated-user-email",
    "x-forwarded-user",
    "x-forwarded-email",
    "x-forwarded-preferred-username",
    "x-auth-request-user",
    "x-auth-request-email",
    "x-auth-request-preferred-username",
];

const TAILSCALE_HEADERS: &[&str] = &[
    "tailscale-user-login",
    "tailscale-user-name",
    "tailscale-user-profile-pic",
    "tailscale-headers-info",
];

/// What kind of principal the proxy authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityKind {
    /// A human user principal.
    User,
    /// A non-human service or machine principal.
    Service,
}

/// An identity verified by a proxy [`Provider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedProxyIdentity {
    /// Stable provider identifier (for example, `"tailscale-serve"`).
    pub provider: String,
    /// Whether the principal is a human user or a service.
    pub kind: IdentityKind,
    /// Provider-scoped subject identifier (never empty for a verified identity).
    pub subject: String,
    /// Verified email address when the provider supplies one.
    pub email: Option<String>,
    /// Display name when the provider supplies one.
    pub name: Option<String>,
}

impl VerifiedProxyIdentity {
    /// Returns `true` when this identity's verified email matches `expected` as an exact
    /// whole-address lowercase comparison.
    ///
    /// Never strips `+tag` subaddressing or dots from the local part or domain.
    #[must_use]
    pub fn matches(&self, expected: &str) -> bool {
        let Some(email) = self.email.as_deref() else {
            return false;
        };
        if email.is_empty() || expected.is_empty() {
            return false;
        }
        // ASCII-only folding: Unicode lowercasing maps U+212A (Kelvin sign) to `k`.
        email.eq_ignore_ascii_case(expected)
    }
}

/// The outcome of authenticating a request against a proxy-identity [`Provider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// No identity headers for this provider were present on the request.
    Absent,
    /// The provider verified the request's identity.
    Verified(VerifiedProxyIdentity),
    /// Identity headers were present or required, but verification failed.
    Denied(String),
}

impl Verdict {
    /// Returns `true` when the verdict is [`Verdict::Verified`].
    #[must_use]
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::Verified(_))
    }

    /// Returns the verified identity, if [`Verdict::Verified`].
    #[must_use]
    pub fn identity(&self) -> Option<&VerifiedProxyIdentity> {
        match self {
            Self::Verified(id) => Some(id),
            Self::Absent | Self::Denied(_) => None,
        }
    }
}

/// Request metadata passed to a proxy-identity [`Provider`].
#[derive(Debug, Clone, Copy)]
pub struct RequestInfo<'a> {
    /// Incoming request headers.
    pub headers: &'a HeaderMap,
    /// Remote peer socket address, when known.
    pub peer: Option<SocketAddr>,
}

/// A proxy-identity provider that extracts and verifies an identity from an incoming request.
pub trait Provider: Send + Sync {
    /// Stable provider identifier (for example, `"tailscale-serve"`).
    fn name(&self) -> &'static str;

    /// Header names read by this provider, stripped before forwarding downstream.
    fn headers(&self) -> &'static [&'static str];

    /// Authenticate the incoming request.
    fn authenticate(&self, req: &RequestInfo<'_>) -> Verdict;
}

impl<P: Provider + ?Sized> Provider for Arc<P> {
    fn name(&self) -> &'static str {
        (**self).name()
    }

    fn headers(&self) -> &'static [&'static str] {
        (**self).headers()
    }

    fn authenticate(&self, req: &RequestInfo<'_>) -> Verdict {
        (**self).authenticate(req)
    }
}

/// Tailscale Serve proxy-identity provider.
///
/// Trusts `Tailscale-User-Login` and `Tailscale-User-Name` **only** when both:
/// 1. the HTTP server itself is configured to listen on a loopback address only, and
/// 2. the incoming connection's peer address is loopback (`127.0.0.0/8` or `::1`).
#[derive(Debug, Clone, Copy)]
pub struct TailscaleServe {
    listen_loopback_only: bool,
}

impl TailscaleServe {
    /// Create a provider from the socket address the HTTP server binds to.
    ///
    /// Tailscale Serve headers are trusted only when `listen_addr.ip().is_loopback()` is `true`.
    #[must_use]
    pub fn from_listen_addr(listen_addr: SocketAddr) -> Self {
        Self {
            listen_loopback_only: listen_addr.ip().is_loopback(),
        }
    }

    /// Create a provider with an explicit `listen_loopback_only` flag.
    #[must_use]
    pub fn new(listen_loopback_only: bool) -> Self {
        Self {
            listen_loopback_only,
        }
    }

    /// Whether the server is configured as listening on loopback only.
    #[must_use]
    pub fn is_listen_loopback_only(&self) -> bool {
        self.listen_loopback_only
    }
}

impl Provider for TailscaleServe {
    fn name(&self) -> &'static str {
        "tailscale-serve"
    }

    fn headers(&self) -> &'static [&'static str] {
        TAILSCALE_HEADERS
    }

    fn authenticate(&self, req: &RequestInfo<'_>) -> Verdict {
        let any_present = TAILSCALE_HEADERS
            .iter()
            .any(|name| req.headers.contains_key(*name));
        if !any_present {
            return Verdict::Absent;
        }
        if !self.listen_loopback_only {
            return Verdict::Denied("tailscale serve requires a loopback listener".to_owned());
        }
        if !req.peer.is_some_and(|peer| peer.ip().is_loopback()) {
            return Verdict::Denied("tailscale serve requires a loopback peer".to_owned());
        }
        let Some(login) = req
            .headers
            .get(&TAILSCALE_USER_LOGIN)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Verdict::Denied("missing or invalid tailscale-user-login header".to_owned());
        };
        let name = req
            .headers
            .get(&TAILSCALE_USER_NAME)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let email = looks_like_email(login).then(|| login.to_owned());
        Verdict::Verified(VerifiedProxyIdentity {
            provider: self.name().to_owned(),
            kind: IdentityKind::User,
            subject: login.to_owned(),
            email,
            name,
        })
    }
}

fn looks_like_email(value: &str) -> bool {
    if value.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty() && !domain.is_empty() && domain.contains('.') && !domain.contains('@')
}

/// Remove every header in [`SPOOFABLE_IDENTITY_HEADERS`] and `extra` from `headers`.
pub fn strip_identity_headers(headers: &mut HeaderMap, extra: &[&str]) {
    for name in SPOOFABLE_IDENTITY_HEADERS {
        headers.remove(*name);
    }
    for name in extra {
        headers.remove(*name);
    }
}

/// Tower [`Layer`] that strips every spoofable proxy-identity header from incoming requests before
/// any downstream provider or handler reads them.
#[derive(Debug, Clone, Default)]
pub struct StripIdentityHeadersLayer {
    extra: Vec<HeaderName>,
}

impl StripIdentityHeadersLayer {
    /// Strip all built-in [`SPOOFABLE_IDENTITY_HEADERS`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Also strip `headers` in addition to [`SPOOFABLE_IDENTITY_HEADERS`].
    #[must_use]
    pub fn with_headers<I>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = HeaderName>,
    {
        self.extra.extend(headers);
        self
    }
}

impl<S> Layer<S> for StripIdentityHeadersLayer {
    type Service = StripIdentityHeaders<S>;

    fn layer(&self, inner: S) -> Self::Service {
        StripIdentityHeaders {
            inner,
            extra: self.extra.clone(),
        }
    }
}

/// Tower [`Service`] produced by [`StripIdentityHeadersLayer`].
#[derive(Debug, Clone)]
pub struct StripIdentityHeaders<S> {
    inner: S,
    extra: Vec<HeaderName>,
}

impl<S, B> Service<Request<B>> for StripIdentityHeaders<S>
where
    S: Service<Request<B>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request<B>) -> Self::Future {
        strip_identity_headers(request.headers_mut(), &[]);
        for name in &self.extra {
            request.headers_mut().remove(name);
        }
        self.inner.call(request)
    }
}

/// Tower [`Layer`] that authenticates each request with a [`Provider`], stores the resulting
/// [`Verdict`] in request extensions, and strips all spoofable identity headers before forwarding
/// the request downstream.
#[derive(Debug, Clone)]
pub struct ProxyIdentityLayer<P> {
    provider: P,
}

impl<P> ProxyIdentityLayer<P> {
    /// Create a layer backed by `provider`.
    #[must_use]
    pub fn new(provider: P) -> Self {
        Self { provider }
    }
}

impl<S, P: Clone> Layer<S> for ProxyIdentityLayer<P> {
    type Service = ProxyIdentity<S, P>;

    fn layer(&self, inner: S) -> Self::Service {
        ProxyIdentity {
            inner,
            provider: self.provider.clone(),
        }
    }
}

/// Tower [`Service`] produced by [`ProxyIdentityLayer`].
#[derive(Debug, Clone)]
pub struct ProxyIdentity<S, P> {
    inner: S,
    provider: P,
}

impl<S, P, B> Service<Request<B>> for ProxyIdentity<S, P>
where
    S: Service<Request<B>>,
    P: Provider,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request<B>) -> Self::Future {
        let peer = peer_addr(&request);
        let verdict = self.provider.authenticate(&RequestInfo {
            headers: request.headers(),
            peer,
        });
        if let Verdict::Denied(ref reason) = verdict {
            tracing::warn!(
                provider = self.provider.name(),
                reason = %reason,
                "proxy_identity_denied"
            );
        }
        strip_identity_headers(request.headers_mut(), self.provider.headers());
        request.extensions_mut().insert(verdict);
        self.inner.call(request)
    }
}

fn peer_addr<B>(request: &Request<B>) -> Option<SocketAddr> {
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
        .or_else(|| request.extensions().get::<SocketAddr>().copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn matches_exact_whole_address_lowercase_only() {
        let id = VerifiedProxyIdentity {
            provider: "tailscale-serve".to_owned(),
            kind: IdentityKind::User,
            subject: "Alice@Example.COM".to_owned(),
            email: Some("Alice@Example.COM".to_owned()),
            name: None,
        };
        assert!(id.matches("alice@example.com"));
        assert!(id.matches("ALICE@EXAMPLE.COM"));
        assert!(!id.matches("alice+tag@example.com"));
        assert!(!id.matches("a.lice@example.com"));
        assert!(!id.matches(""));
    }

    #[test]
    fn matches_rejects_non_ascii_lookalikes() {
        let id = VerifiedProxyIdentity {
            provider: "tailscale-serve".to_owned(),
            kind: IdentityKind::User,
            subject: "kim@example.com".to_owned(),
            email: Some("kim@example.com".to_owned()),
            name: None,
        };
        // U+212A KELVIN SIGN lowercases to ASCII `k` under Unicode folding.
        assert!(!id.matches("\u{212A}im@example.com"));
        assert!(id.matches("KIM@Example.com"));
    }

    #[test]
    fn tailscale_serve_requires_loopback_listener_and_loopback_peer() {
        let mut headers = HeaderMap::new();
        headers.insert(
            TAILSCALE_USER_LOGIN,
            HeaderValue::from_static("a@example.com"),
        );

        let loopback_listener = TailscaleServe::from_listen_addr("127.0.0.1:8080".parse().unwrap());
        let any_listener = TailscaleServe::from_listen_addr("0.0.0.0:8080".parse().unwrap());

        assert!(matches!(
            loopback_listener.authenticate(&RequestInfo {
                headers: &headers,
                peer: Some("127.0.0.1:50000".parse().unwrap()),
            }),
            Verdict::Verified(_)
        ));
        assert!(matches!(
            loopback_listener.authenticate(&RequestInfo {
                headers: &headers,
                peer: Some("203.0.113.5:50000".parse().unwrap()),
            }),
            Verdict::Denied(_)
        ));
        assert!(matches!(
            any_listener.authenticate(&RequestInfo {
                headers: &headers,
                peer: Some("127.0.0.1:50000".parse().unwrap()),
            }),
            Verdict::Denied(_)
        ));
    }
}
