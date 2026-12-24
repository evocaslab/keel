//! A `reqwest` client with safe defaults, a capped body read, and a helper that keeps URLs out of logs.
//!
//! `reqwest` follows up to 10 redirects and has no timeout by default, and reads a body of any size. A client from
//! [`client`] follows no redirect and gives up in time; [`read_capped`] stops at a size you choose.
//!
//! ```no_run
//! use std::time::Duration;
//! use keel::http::{ClientConfig, client, read_capped};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let config = ClientConfig::new(Duration::from_secs(5), Duration::from_secs(20));
//! let http = client(&config)?;
//! let response = http.get("https://api.example.com/items").send().await?;
//! let body = read_capped(response, 1024 * 1024).await?;
//! # let _ = body;
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::time::Duration;

use reqwest::redirect::Policy;

/// Settings for [`client`]. Redirects are refused unless [`ClientConfig::same_origin_redirects`] allows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    connect_timeout: Duration,
    total_timeout: Option<Duration>,
    user_agent: Option<String>,
    no_proxy: bool,
    same_origin_redirects: bool,
    https_only: bool,
}

impl ClientConfig {
    /// A config with the connect timeout and the total (whole request, body included) timeout.
    #[must_use]
    pub fn new(connect_timeout: Duration, total_timeout: Duration) -> Self {
        Self {
            total_timeout: Some(total_timeout),
            ..Self::streaming(connect_timeout)
        }
    }

    /// A config with no total timeout, only for a client that reads an endless stream. Its caller bounds every
    /// other request with [`reqwest::RequestBuilder::timeout`] and times out the stream's silence itself.
    #[must_use]
    pub fn streaming(connect_timeout: Duration) -> Self {
        Self {
            connect_timeout,
            total_timeout: None,
            user_agent: None,
            no_proxy: false,
            same_origin_redirects: false,
            https_only: false,
        }
    }

    /// Send this `User-Agent` instead of `keel/<version>`.
    #[must_use]
    pub fn user_agent(mut self, value: &str) -> Self {
        self.user_agent = Some(value.to_owned());
        self
    }

    /// Ignore the proxy environment variables (for calls to local services).
    #[must_use]
    pub fn no_proxy(mut self) -> Self {
        self.no_proxy = true;
        self
    }

    /// Follow up to 5 redirects that keep the scheme, host and port of the first URL. Any other redirect answer
    /// is returned as it is.
    #[must_use]
    pub fn same_origin_redirects(mut self) -> Self {
        self.same_origin_redirects = true;
        self
    }

    /// Refuse every URL that is not `https`.
    #[must_use]
    pub fn https_only(mut self) -> Self {
        self.https_only = true;
        self
    }
}

/// The `User-Agent` sent when none is configured.
pub const DEFAULT_USER_AGENT: &str = concat!("keel/", env!("CARGO_PKG_VERSION"));

/// The most redirects followed when they are allowed.
const MAX_REDIRECTS: usize = 5;

fn same_origin_policy() -> Policy {
    Policy::custom(|attempt| {
        // `previous` holds the first URL and every redirect already followed.
        let same = attempt
            .previous()
            .first()
            .is_some_and(|first| first.origin() == attempt.url().origin());
        if same && attempt.previous().len() <= MAX_REDIRECTS {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// Build the client.
///
/// # Errors
///
/// The builder error (for example a TLS backend that cannot start); it is never swallowed into a default client
/// that would lose the timeouts.
pub fn client(config: &ClientConfig) -> Result<reqwest::Client, reqwest::Error> {
    let redirects = if config.same_origin_redirects {
        same_origin_policy()
    } else {
        Policy::none()
    };
    let mut builder = reqwest::Client::builder()
        .connect_timeout(config.connect_timeout)
        .redirect(redirects)
        .https_only(config.https_only)
        .user_agent(config.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT));
    if let Some(total) = config.total_timeout {
        builder = builder.timeout(total);
    }
    if config.no_proxy {
        builder = builder.no_proxy();
    }
    builder.build()
}

/// Why [`read_capped`] gave no body.
#[derive(Debug)]
#[non_exhaustive]
pub enum BodyError {
    /// The body is longer than `limit` bytes.
    TooLarge {
        /// The limit that was passed.
        limit: usize,
    },
    /// Reading failed (a broken connection, a timeout). The URL is already stripped.
    Read(reqwest::Error),
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit } => write!(f, "response body over {limit} bytes"),
            Self::Read(error) => write!(f, "reading the response body failed: {error}"),
        }
    }
}

impl std::error::Error for BodyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TooLarge { .. } => None,
            Self::Read(error) => Some(error),
        }
    }
}

/// The whole body, if it is at most `limit` bytes. A longer declared length is refused before any byte is read,
/// an undeclared one as soon as the bytes pass the limit.
///
/// # Errors
///
/// [`BodyError::TooLarge`], or [`BodyError::Read`] when reading fails.
pub async fn read_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, BodyError> {
    let too_large = BodyError::TooLarge { limit };
    if response
        .content_length()
        .is_some_and(|length| usize::try_from(length).map_or(true, |length| length > limit))
    {
        return Err(too_large);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| BodyError::Read(strip_url(e)))?
    {
        if chunk.len() > limit - body.len() {
            return Err(too_large);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The error without its URL, for logs: the URL can carry a token or a query with personal data.
#[must_use]
pub fn strip_url(error: reqwest::Error) -> reqwest::Error {
    error.without_url()
}
