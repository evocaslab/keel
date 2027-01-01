//! Cloudflare Access provider: verifies the `Cf-Access-Jwt-Assertion` JWT against the team's JWKS.
//!
//! The token is signed by the team's keys (`https://<team domain>/cdn-cgi/access/certs`), so the
//! signature, not the network peer, is the trust anchor: a request that carries a token which fails any
//! check is [`Verdict::Denied`], never silently anonymous. Checked: algorithm (RS256 only), signature,
//! `iss` (`https://<team domain>`), `aud` (the application tag), `exp` and `nbf` (against the injected
//! [`Clock`], no leeway). A token with an empty `sub` is a service token ([`IdentityKind::Service`],
//! subject = its `common_name`).
//!
//! Keys are cached. An unknown `kid` (key rotation) triggers one refetch, at most once per
//! [`CloudflareAccess::with_min_refetch`] interval so a flood of forged `kid`s cannot hammer the certs URL.
//! The refetch is async, so it happens in [`CloudflareAccess::authenticate_async`] (use it in an axum
//! middleware); the sync [`Provider`] impl, used by `ProxyIdentityLayer`, reads the cache only and denies an
//! unknown `kid`. Prime the cache with [`CloudflareAccess::refresh`] at start-up.
//!
//! Configuration is [`CloudflareAccessConfig`]: an empty `aud` (or team domain) switches the provider off
//! ([`CloudflareAccess::from_config`] returns `None`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use axum::http::HeaderName;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;

use super::{IdentityKind, Provider, RequestInfo, Verdict, VerifiedProxyIdentity};
use crate::clock::{Clock, SystemClock};

/// Header carrying the Access JWT.
pub const CF_ACCESS_JWT_ASSERTION: HeaderName = HeaderName::from_static("cf-access-jwt-assertion");

const HEADERS: &[&str] = &[
    "cf-access-jwt-assertion",
    "cf-access-authenticated-user-email",
];

/// Default minimum seconds between two JWKS refetches triggered by an unknown `kid`.
const DEFAULT_MIN_REFETCH_SECS: i64 = 60;

/// Settings for the provider. Empty `aud` or empty `team_domain` means "off".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudflareAccessConfig {
    /// The team domain, for example `example.cloudflareaccess.com` (a leading `https://` and a trailing `/`
    /// are tolerated).
    pub team_domain: String,
    /// The application audience tag the token must carry in `aud`.
    pub aud: String,
}

impl CloudflareAccessConfig {
    /// `true` when both the team domain and the audience are set.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.aud.trim().is_empty() && !self.normalized_team_domain().is_empty()
    }

    fn normalized_team_domain(&self) -> String {
        let domain = self.team_domain.trim();
        let domain = domain.strip_prefix("https://").unwrap_or(domain);
        domain.trim_end_matches('/').to_owned()
    }
}

/// Where the signing keys come from.
pub trait JwksSource: Send + Sync {
    /// Fetch the current key set.
    fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>>;
}

/// The largest key set read: a real one is a few KiB.
const MAX_JWKS_BYTES: usize = 1024 * 1024;

/// The team's certs URL over HTTPS (use the client from [`crate::http::client`], which has timeouts).
#[derive(Debug, Clone)]
pub struct HttpJwks {
    client: reqwest::Client,
    url: String,
}

impl HttpJwks {
    /// Fetch from `url` with `client`.
    #[must_use]
    pub fn new(client: reqwest::Client, url: String) -> Self {
        Self { client, url }
    }
}

impl JwksSource for HttpJwks {
    fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>> {
        Box::pin(async move {
            let response = self
                .client
                .get(&self.url)
                .send()
                .await
                .map_err(|e| format!("jwks request failed: {}", crate::http::strip_url(e)))?;
            let response = response
                .error_for_status()
                .map_err(|e| format!("jwks request failed: {}", crate::http::strip_url(e)))?;
            let bytes = crate::http::read_capped(response, MAX_JWKS_BYTES)
                .await
                .map_err(|e| format!("jwks body failed: {e}"))?;
            serde_json::from_slice(&bytes).map_err(|e| format!("jwks is not valid JSON: {e}"))
        })
    }
}

#[derive(Debug, Deserialize)]
struct Claims {
    #[serde(default)]
    sub: String,
    email: Option<String>,
    name: Option<String>,
    common_name: Option<String>,
    exp: i64,
    nbf: Option<i64>,
}

#[derive(Debug, Default)]
struct Cache {
    keys: Option<JwkSet>,
    last_fetch: Option<i64>,
}

/// Why a token was not accepted.
#[derive(Debug)]
enum Failure {
    /// The `kid` is not in the cached key set (it may be a rotation).
    UnknownKey,
    Denied(String),
}

/// The Cloudflare Access [`Provider`].
pub struct CloudflareAccess {
    issuer: String,
    audience: String,
    certs_url: String,
    source: Arc<dyn JwksSource>,
    clock: Arc<dyn Clock>,
    min_refetch_secs: i64,
    cache: Arc<Mutex<Cache>>,
    /// Held over a refetch for an unknown `kid`, so the others wait for its keys.
    refetch: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for CloudflareAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareAccess")
            .field("issuer", &self.issuer)
            .field("certs_url", &self.certs_url)
            .finish_non_exhaustive()
    }
}

impl CloudflareAccess {
    /// Build from `config` fetching keys over HTTPS with `client`; `None` when the config is off.
    #[must_use]
    pub fn from_config(config: &CloudflareAccessConfig, client: reqwest::Client) -> Option<Self> {
        if !config.is_enabled() {
            return None;
        }
        let domain = config.normalized_team_domain();
        let certs_url = format!("https://{domain}/cdn-cgi/access/certs");
        let source = Arc::new(HttpJwks::new(client, certs_url));
        Some(Self::with_source(config, source))
    }

    /// Build from `config` with a custom key source (tests, or a fixed key set). The config should be
    /// enabled; with an empty audience no token can pass.
    #[must_use]
    pub fn with_source(config: &CloudflareAccessConfig, source: Arc<dyn JwksSource>) -> Self {
        let domain = config.normalized_team_domain();
        Self {
            issuer: format!("https://{domain}"),
            audience: config.aud.trim().to_owned(),
            certs_url: format!("https://{domain}/cdn-cgi/access/certs"),
            source,
            clock: Arc::new(SystemClock),
            min_refetch_secs: DEFAULT_MIN_REFETCH_SECS,
            cache: Arc::default(),
            refetch: Arc::default(),
        }
    }

    /// Use `clock` for `exp`, `nbf` and the refetch throttle.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Minimum seconds between refetches caused by an unknown `kid` (default 60).
    #[must_use]
    pub fn with_min_refetch(mut self, seconds: i64) -> Self {
        self.min_refetch_secs = seconds;
        self
    }

    /// The certs URL (`https://<team domain>/cdn-cgi/access/certs`).
    #[must_use]
    pub fn certs_url(&self) -> &str {
        &self.certs_url
    }

    /// Fetch the key set now and replace the cache.
    ///
    /// # Errors
    ///
    /// The fetch or parse failure text; the old cache is kept.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime: the fetch runs as a task, so a dropped caller does not stop it.
    pub async fn refresh(&self) -> Result<(), String> {
        let one_at_a_time = Arc::clone(&self.refetch).lock_owned().await;
        self.fetch_keys(one_at_a_time).await
    }

    /// [`CloudflareAccess::refresh`] for a caller that holds the refetch lock. The task keeps the lock until
    /// the keys are stored: a dropped request neither loses them nor lets a second fetch start.
    async fn fetch_keys(
        &self,
        one_at_a_time: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<(), String> {
        // Stamped before the fetch: a failing or slow certs URL is throttled too.
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last_fetch = Some(self.clock.unix_seconds());
        let (source, cache) = (Arc::clone(&self.source), Arc::clone(&self.cache));
        let fetch = tokio::spawn(async move {
            let _one_at_a_time = one_at_a_time;
            let keys = source.fetch().await?;
            cache.lock().unwrap_or_else(PoisonError::into_inner).keys = Some(keys);
            Ok::<(), String>(())
        });
        fetch
            .await
            .map_err(|e| format!("jwks fetch stopped: {e}"))?
    }

    /// Authenticate with a refetch of the key set when the token's `kid` is unknown (key rotation).
    pub async fn authenticate_async(&self, req: &RequestInfo<'_>) -> Verdict {
        let token = match Self::token(req) {
            None => return Verdict::Absent,
            Some(Err(reason)) => return Verdict::Denied(reason),
            Some(Ok(token)) => token,
        };
        match self.check(token) {
            Ok(identity) => Verdict::Verified(identity),
            Err(Failure::Denied(reason)) => Verdict::Denied(reason),
            Err(Failure::UnknownKey) => self.after_refetch(token).await,
        }
    }

    /// The verdict for a token with an unknown `kid`, once the key set is as new as the throttle allows.
    async fn after_refetch(&self, token: &str) -> Verdict {
        let one_at_a_time = Arc::clone(&self.refetch).lock_owned().await;
        // Another request may have fetched the key while this one waited.
        let mut checked = self.check(token);
        if matches!(checked, Err(Failure::UnknownKey)) && self.may_refetch() {
            if let Err(reason) = self.fetch_keys(one_at_a_time).await {
                return Verdict::Denied(format!("unknown signing key; {reason}"));
            }
            checked = self.check(token);
        }
        match checked {
            Ok(identity) => Verdict::Verified(identity),
            Err(Failure::UnknownKey) => Verdict::Denied("unknown signing key".to_owned()),
            Err(Failure::Denied(reason)) => Verdict::Denied(reason),
        }
    }

    fn may_refetch(&self) -> bool {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache
            .last_fetch
            .is_none_or(|at| self.clock.unix_seconds() - at >= self.min_refetch_secs)
    }

    /// The header value: `None` when absent, `Some(Err)` when present but unreadable.
    fn token<'a>(req: &RequestInfo<'a>) -> Option<Result<&'a str, String>> {
        let value = req.headers.get(&CF_ACCESS_JWT_ASSERTION)?;
        Some(
            value
                .to_str()
                .ok()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| "unreadable cf-access-jwt-assertion header".to_owned()),
        )
    }

    fn check(&self, token: &str) -> Result<VerifiedProxyIdentity, Failure> {
        let denied = |reason: &str| Failure::Denied(reason.to_owned());
        let header = decode_header(token).map_err(|_| denied("malformed token"))?;
        if header.alg != Algorithm::RS256 {
            return Err(denied("unsupported token algorithm"));
        }
        let kid = header.kid.ok_or_else(|| denied("token has no kid"))?;
        let key = {
            let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            let jwk = cache
                .keys
                .as_ref()
                .and_then(|keys| keys.find(&kid))
                .ok_or(Failure::UnknownKey)?;
            DecodingKey::from_jwk(jwk).map_err(|_| denied("unusable signing key"))?
        };
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[&self.issuer]);
        validation.set_audience(&[&self.audience]);
        validation.set_required_spec_claims(&["exp", "iss", "aud"]);
        // exp and nbf are checked below against the injected clock.
        validation.validate_exp = false;
        validation.validate_nbf = false;
        let claims = decode::<Claims>(token, &key, &validation)
            .map_err(|e| Failure::Denied(format!("token rejected: {:?}", e.kind())))?
            .claims;
        let now = self.clock.unix_seconds();
        if claims.exp <= now {
            return Err(denied("token expired"));
        }
        if claims.nbf.is_some_and(|nbf| nbf > now) {
            return Err(denied("token not yet valid"));
        }
        Self::identity(claims)
    }

    fn identity(claims: Claims) -> Result<VerifiedProxyIdentity, Failure> {
        let non_empty =
            |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        if claims.sub.trim().is_empty() {
            let Some(client_id) = non_empty(claims.common_name) else {
                return Err(Failure::Denied(
                    "service token has no common_name".to_owned(),
                ));
            };
            return Ok(VerifiedProxyIdentity {
                provider: "cloudflare-access".to_owned(),
                kind: IdentityKind::Service,
                subject: client_id,
                email: None,
                name: None,
            });
        }
        Ok(VerifiedProxyIdentity {
            provider: "cloudflare-access".to_owned(),
            kind: IdentityKind::User,
            subject: claims.sub.trim().to_owned(),
            email: non_empty(claims.email),
            name: non_empty(claims.name),
        })
    }
}

impl Provider for CloudflareAccess {
    fn name(&self) -> &'static str {
        "cloudflare-access"
    }

    fn headers(&self) -> &'static [&'static str] {
        HEADERS
    }

    /// Cache-only verification: an unknown `kid` is denied (use [`CloudflareAccess::authenticate_async`] to
    /// refetch).
    fn authenticate(&self, req: &RequestInfo<'_>) -> Verdict {
        match Self::token(req) {
            None => Verdict::Absent,
            Some(Err(reason)) => Verdict::Denied(reason),
            Some(Ok(token)) => match self.check(token) {
                Ok(identity) => Verdict::Verified(identity),
                Err(Failure::Denied(reason)) => Verdict::Denied(reason),
                Err(Failure::UnknownKey) => Verdict::Denied("unknown signing key".to_owned()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeyPair, KeySize};
    use aws_lc_rs::signature::KeyPair as _;
    use axum::http::{HeaderMap, HeaderValue};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use jsonwebtoken::{EncodingKey, Header, encode};
    use serde_json::json;
    use time::OffsetDateTime;

    use super::*;
    use crate::clock::FixedClock;

    const ISS: &str = "https://team.example.test";
    const AUD: &str = "app-tag-1";

    struct TestKey {
        encoding: EncodingKey,
        jwk: serde_json::Value,
    }

    fn make_key(kid: &str) -> TestKey {
        let pair = KeyPair::generate(KeySize::Rsa2048).expect("generate key");
        let pkcs8 = AsDer::<Pkcs8V1Der>::as_der(&pair).expect("der");
        // jsonwebtoken wants PKCS#1, aws-lc-rs writes PKCS#8: a 2048-bit RSA PKCS#8 wraps the PKCS#1
        // structure after a fixed 26-byte header (SEQUENCE, version, rsaEncryption id, OCTET STRING).
        let pkcs1 = &pkcs8.as_ref()[26..];
        assert_eq!(
            &pkcs1[..4],
            [0x30, 0x82, pkcs1[2], pkcs1[3]],
            "PKCS#1 sequence"
        );
        let public = pair.public_key();
        let n = URL_SAFE_NO_PAD.encode(public.modulus().big_endian_without_leading_zero());
        let e = URL_SAFE_NO_PAD.encode(public.exponent().big_endian_without_leading_zero());
        TestKey {
            encoding: EncodingKey::from_rsa_der(pkcs1),
            jwk: json!({"kty": "RSA", "alg": "RS256", "use": "sig", "kid": kid, "n": n, "e": e}),
        }
    }

    fn key_a() -> &'static TestKey {
        static K: OnceLock<TestKey> = OnceLock::new();
        K.get_or_init(|| make_key("kid-a"))
    }

    /// Same `kid` as `key_a`, different key material.
    fn key_evil() -> &'static TestKey {
        static K: OnceLock<TestKey> = OnceLock::new();
        K.get_or_init(|| make_key("kid-a"))
    }

    fn key_b() -> &'static TestKey {
        static K: OnceLock<TestKey> = OnceLock::new();
        K.get_or_init(|| make_key("kid-b"))
    }

    fn keyset(keys: &[&TestKey]) -> JwkSet {
        let jwks: Vec<_> = keys.iter().map(|k| k.jwk.clone()).collect();
        serde_json::from_value(json!({ "keys": jwks })).expect("jwk set")
    }

    struct StubSource {
        sets: Mutex<Vec<JwkSet>>,
        fetches: AtomicUsize,
    }

    impl StubSource {
        /// Each fetch pops the next set; the last one repeats.
        fn new(sets: Vec<JwkSet>) -> Arc<Self> {
            Arc::new(Self {
                sets: Mutex::new(sets),
                fetches: AtomicUsize::new(0),
            })
        }
    }

    impl JwksSource for StubSource {
        fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            let mut sets = self.sets.lock().unwrap();
            let set = if sets.len() > 1 {
                sets.remove(0)
            } else {
                sets[0].clone()
            };
            Box::pin(async move { Ok(set) })
        }
    }

    fn now() -> i64 {
        1_800_000_000
    }

    fn clock() -> Arc<FixedClock> {
        Arc::new(FixedClock::new(
            OffsetDateTime::from_unix_timestamp(now()).unwrap(),
        ))
    }

    fn config() -> CloudflareAccessConfig {
        CloudflareAccessConfig {
            team_domain: "team.example.test".to_owned(),
            aud: AUD.to_owned(),
        }
    }

    fn provider(source: &Arc<StubSource>, clock: &Arc<FixedClock>) -> CloudflareAccess {
        CloudflareAccess::with_source(&config(), source.clone() as Arc<dyn JwksSource>)
            .with_clock(clock.clone())
    }

    fn token(key: &TestKey, kid: &str, claims: &serde_json::Value) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(kid.to_owned());
        encode(&header, claims, &key.encoding).expect("sign")
    }

    fn user_claims() -> serde_json::Value {
        json!({
            "iss": ISS, "aud": [AUD], "exp": now() + 600, "nbf": now() - 10,
            "sub": "user-1", "email": "Alice@Example.com", "name": "Alice",
        })
    }

    fn headers(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            CF_ACCESS_JWT_ASSERTION,
            HeaderValue::from_str(token).unwrap(),
        );
        headers
    }

    fn peer(addr: &str) -> SocketAddr {
        addr.parse().unwrap()
    }

    fn verdict(
        p: &CloudflareAccess,
        headers: &HeaderMap,
        peer: impl Into<Option<SocketAddr>>,
    ) -> Verdict {
        p.authenticate(&RequestInfo {
            headers,
            peer: peer.into(),
        })
    }

    fn primed(keys: &[&TestKey]) -> (CloudflareAccess, Arc<StubSource>, Arc<FixedClock>) {
        let source = StubSource::new(vec![keyset(keys)]);
        let clock = clock();
        let p = provider(&source, &clock);
        block_on(p.refresh()).unwrap();
        (p, source, clock)
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn denied_with(v: &Verdict, needle: &str) {
        match v {
            Verdict::Denied(reason) => {
                assert!(reason.contains(needle), "{reason:?} lacks {needle:?}");
            }
            other => panic!("expected Denied({needle}), got {other:?}"),
        }
    }

    #[test]
    fn valid_user_token_is_verified() {
        let (p, ..) = primed(&[key_a()]);
        let h = headers(&token(key_a(), "kid-a", &user_claims()));
        let v = verdict(&p, &h, peer("203.0.113.5:4000"));
        let id = v.identity().expect("verified");
        assert_eq!(id.provider, "cloudflare-access");
        assert_eq!(id.kind, IdentityKind::User);
        assert_eq!(id.subject, "user-1");
        assert_eq!(id.email.as_deref(), Some("Alice@Example.com"));
        assert_eq!(id.name.as_deref(), Some("Alice"));
        assert!(id.matches("alice@example.com"));
    }

    #[test]
    fn audience_may_be_a_plain_string() {
        let (p, ..) = primed(&[key_a()]);
        let mut claims = user_claims();
        claims["aud"] = json!(AUD);
        let h = headers(&token(key_a(), "kid-a", &claims));
        assert!(verdict(&p, &h, None).is_verified());
    }

    #[test]
    fn service_token_with_empty_sub_is_a_service() {
        let (p, ..) = primed(&[key_a()]);
        let mut claims = user_claims();
        claims["sub"] = json!("");
        claims["common_name"] = json!("client-id.access");
        let h = headers(&token(key_a(), "kid-a", &claims));
        let v = verdict(&p, &h, None);
        let id = v.identity().expect("verified");
        assert_eq!(id.kind, IdentityKind::Service);
        assert_eq!(id.subject, "client-id.access");
        assert_eq!(id.email, None);
    }

    #[test]
    fn service_token_without_a_client_id_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let mut claims = user_claims();
        claims["sub"] = json!("");
        let h = headers(&token(key_a(), "kid-a", &claims));
        denied_with(&verdict(&p, &h, None), "common_name");
    }

    #[test]
    fn expired_token_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let mut claims = user_claims();
        claims["exp"] = json!(now() - 1);
        let h = headers(&token(key_a(), "kid-a", &claims));
        denied_with(&verdict(&p, &h, None), "expired");
    }

    #[test]
    fn rs256_token_without_kid_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let tok = encode(
            &Header::new(Algorithm::RS256),
            &user_claims(),
            &key_a().encoding,
        )
        .expect("sign");
        denied_with(&verdict(&p, &headers(&tok), None), "token has no kid");
    }

    #[test]
    fn an_unusable_signing_key_is_denied() {
        let bad = json!({"keys": [{"kty": "RSA", "kid": "kid-a", "n": "!", "e": "AQAB"}]});
        let source = StubSource::new(vec![serde_json::from_value(bad).expect("jwk set")]);
        let p = provider(&source, &clock());
        block_on(p.refresh()).unwrap();
        let h = headers(&token(key_a(), "kid-a", &user_claims()));
        denied_with(&verdict(&p, &h, None), "unusable signing key");
    }

    #[test]
    fn token_not_yet_valid_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let mut claims = user_claims();
        claims["nbf"] = json!(now() + 30);
        let h = headers(&token(key_a(), "kid-a", &claims));
        denied_with(&verdict(&p, &h, None), "not yet valid");
    }

    #[test]
    fn token_expires_as_the_clock_moves() {
        let (p, _, clock) = primed(&[key_a()]);
        let h = headers(&token(key_a(), "kid-a", &user_claims()));
        assert!(verdict(&p, &h, None).is_verified());
        clock.advance(time::Duration::seconds(601));
        denied_with(&verdict(&p, &h, None), "expired");
    }

    #[test]
    fn wrong_audience_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let mut claims = user_claims();
        claims["aud"] = json!(["another-app"]);
        let h = headers(&token(key_a(), "kid-a", &claims));
        denied_with(&verdict(&p, &h, None), "InvalidAudience");
    }

    #[test]
    fn wrong_issuer_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let mut claims = user_claims();
        claims["iss"] = json!("https://other.example.test");
        let h = headers(&token(key_a(), "kid-a", &claims));
        denied_with(&verdict(&p, &h, None), "InvalidIssuer");
    }

    #[test]
    fn bad_signature_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        // Signed by another key but claiming the trusted kid.
        let h = headers(&token(key_evil(), "kid-a", &user_claims()));
        denied_with(&verdict(&p, &h, None), "InvalidSignature");
    }

    #[test]
    fn tampered_payload_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let good = token(key_a(), "kid-a", &user_claims());
        let mut parts: Vec<&str> = good.split('.').collect();
        let forged = URL_SAFE_NO_PAD.encode(
            json!({"iss": ISS, "aud": AUD, "exp": now() + 600, "sub": "admin"}).to_string(),
        );
        parts[1] = &forged;
        let h = headers(&parts.join("."));
        denied_with(&verdict(&p, &h, None), "InvalidSignature");
    }

    #[test]
    fn missing_header_is_absent() {
        let (p, ..) = primed(&[key_a()]);
        assert_eq!(verdict(&p, &HeaderMap::new(), None), Verdict::Absent);
    }

    #[test]
    fn empty_or_garbage_header_is_denied_not_absent() {
        let (p, ..) = primed(&[key_a()]);
        denied_with(&verdict(&p, &headers("not-a-jwt"), None), "malformed");
        let mut h = HeaderMap::new();
        h.insert(CF_ACCESS_JWT_ASSERTION, HeaderValue::from_static(""));
        denied_with(&verdict(&p, &h, None), "unreadable");
    }

    #[test]
    fn loopback_peer_is_not_trusted_without_a_valid_token() {
        let (p, ..) = primed(&[key_a()]);
        // A loopback peer (the tunnel daemon) with the identity e-mail header but no token: no identity.
        let mut h = HeaderMap::new();
        h.insert(
            "cf-access-authenticated-user-email",
            HeaderValue::from_static("admin@example.com"),
        );
        assert_eq!(verdict(&p, &h, peer("127.0.0.1:5000")), Verdict::Absent);
        // A forged token from a loopback peer is still denied; a valid one verifies from loopback or not.
        denied_with(
            &verdict(&p, &headers("a.b.c"), peer("127.0.0.1:5000")),
            "malformed",
        );
        let good = headers(&token(key_a(), "kid-a", &user_claims()));
        assert!(verdict(&p, &good, peer("127.0.0.1:5000")).is_verified());
        assert!(verdict(&p, &good, peer("203.0.113.5:5000")).is_verified());
    }

    #[test]
    fn wrong_algorithm_is_denied() {
        let (p, ..) = primed(&[key_a()]);
        let none = format!(
            "{}.{}.",
            URL_SAFE_NO_PAD.encode(r#"{"alg":"none","kid":"kid-a"}"#),
            URL_SAFE_NO_PAD.encode(user_claims().to_string()),
        );
        let v = verdict(&p, &headers(&none), None);
        assert!(matches!(v, Verdict::Denied(_)), "{v:?}");
    }

    #[test]
    fn non_rs256_algorithm_is_denied_as_unsupported() {
        let (p, ..) = primed(&[key_a()]);
        let tok = format!(
            "{}.{}.{}",
            URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","kid":"kid-a"}"#),
            URL_SAFE_NO_PAD.encode(user_claims().to_string()),
            URL_SAFE_NO_PAD.encode(b"sig"),
        );
        let v = verdict(&p, &headers(&tok), None);
        denied_with(&v, "unsupported token algorithm");
    }

    /// Answers only after a few scheduler turns, as a real request does.
    struct SlowSource(Arc<StubSource>);

    impl JwksSource for SlowSource {
        fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>> {
            Box::pin(async move {
                for _ in 0..8 {
                    tokio::task::yield_now().await;
                }
                self.0.fetch().await
            })
        }
    }

    #[test]
    fn requests_during_a_key_rotation_wait_for_the_one_fetch() {
        let source = StubSource::new(vec![keyset(&[key_b()])]);
        let p = CloudflareAccess::with_source(&config(), Arc::new(SlowSource(source.clone())))
            .with_clock(clock());
        let h = headers(&token(key_b(), "kid-b", &user_claims()));
        let request = RequestInfo {
            headers: &h,
            peer: None,
        };
        let (first, second) = block_on(async {
            tokio::join!(
                p.authenticate_async(&request),
                p.authenticate_async(&request)
            )
        });
        assert!(first.is_verified(), "{first:?}");
        assert!(second.is_verified(), "{second:?}");
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_dropped_request_does_not_lose_the_key_fetch() {
        let source = StubSource::new(vec![keyset(&[key_a()])]);
        let p = CloudflareAccess::with_source(&config(), Arc::new(SlowSource(source.clone())))
            .with_clock(clock());
        let h = headers(&token(key_a(), "kid-a", &user_claims()));
        let info = RequestInfo {
            headers: &h,
            peer: None,
        };
        tokio::select! {
            biased;
            v = p.authenticate_async(&info) => panic!("answered at once: {v:?}"),
            () = tokio::task::yield_now() => {}
        }
        let v = p.authenticate_async(&info).await;
        assert!(v.is_verified(), "{v:?}");
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn sync_path_denies_an_unknown_kid_without_fetching() {
        let (p, source, _) = primed(&[key_a()]);
        let h = headers(&token(key_b(), "kid-b", &user_claims()));
        denied_with(&verdict(&p, &h, None), "unknown signing key");
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn key_rotation_refetches_on_an_unknown_kid() {
        let source = StubSource::new(vec![keyset(&[key_a()]), keyset(&[key_a(), key_b()])]);
        let clock = clock();
        let p = provider(&source, &clock);
        p.refresh().await.unwrap();
        let h = headers(&token(key_b(), "kid-b", &user_claims()));
        let info = RequestInfo {
            headers: &h,
            peer: None,
        };
        // Before the throttle interval passed the key set is not refetched.
        assert!(matches!(
            p.authenticate_async(&info).await,
            Verdict::Denied(_)
        ));
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
        clock.advance(time::Duration::seconds(61));
        assert!(p.authenticate_async(&info).await.is_verified());
        assert_eq!(source.fetches.load(Ordering::SeqCst), 2);
        // The new key is cached: the sync path accepts it now.
        assert!(verdict(&p, &h, None).is_verified());
        // And the old key still works.
        let old = headers(&token(key_a(), "kid-a", &user_claims()));
        assert!(verdict(&p, &old, None).is_verified());
    }

    #[tokio::test]
    async fn forged_kids_do_not_hammer_the_certs_url() {
        let source = StubSource::new(vec![keyset(&[key_a()])]);
        let clock = clock();
        let p = provider(&source, &clock);
        let h = headers(&token(key_b(), "kid-b", &user_claims()));
        let info = RequestInfo {
            headers: &h,
            peer: None,
        };
        for _ in 0..5 {
            assert!(matches!(
                p.authenticate_async(&info).await,
                Verdict::Denied(_)
            ));
        }
        // First call fetched (empty cache), the rest were throttled.
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
    }

    struct FailingSource(AtomicUsize);

    impl JwksSource for FailingSource {
        fn fetch(&self) -> Pin<Box<dyn Future<Output = Result<JwkSet, String>> + Send + '_>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("certs URL is down".to_owned()) })
        }
    }

    #[tokio::test]
    async fn a_failing_certs_url_is_throttled_too() {
        let source = Arc::new(FailingSource(AtomicUsize::new(0)));
        let clock = clock();
        let p = CloudflareAccess::with_source(&config(), source.clone()).with_clock(clock.clone());
        let h = headers(&token(key_a(), "kid-a", &user_claims()));
        let info = RequestInfo {
            headers: &h,
            peer: None,
        };
        for _ in 0..5 {
            denied_with(&p.authenticate_async(&info).await, "unknown signing key");
        }
        assert_eq!(source.0.load(Ordering::SeqCst), 1);
        clock.advance(time::Duration::seconds(61));
        denied_with(&p.authenticate_async(&info).await, "certs URL is down");
        assert_eq!(source.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn empty_config_is_off() {
        let client = reqwest::Client::new();
        for cfg in [
            CloudflareAccessConfig::default(),
            CloudflareAccessConfig {
                team_domain: "team.example.test".to_owned(),
                aud: " ".to_owned(),
            },
            CloudflareAccessConfig {
                team_domain: String::new(),
                aud: AUD.to_owned(),
            },
        ] {
            assert!(!cfg.is_enabled());
            assert!(CloudflareAccess::from_config(&cfg, client.clone()).is_none());
        }
    }

    #[test]
    fn team_domain_is_normalised_into_the_certs_url() {
        let client = reqwest::Client::new();
        for domain in ["team.example.test", "https://team.example.test/"] {
            let cfg = CloudflareAccessConfig {
                team_domain: domain.to_owned(),
                aud: AUD.to_owned(),
            };
            let p = CloudflareAccess::from_config(&cfg, client.clone()).expect("enabled");
            assert_eq!(
                p.certs_url(),
                "https://team.example.test/cdn-cgi/access/certs"
            );
        }
    }
}
