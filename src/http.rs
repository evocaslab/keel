//! A `reqwest` client with explicit timeouts, and a helper that keeps URLs out of logs.

use std::time::Duration;

/// Settings for [`client`]. Both timeouts are required: there is no hidden default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    connect_timeout: Duration,
    total_timeout: Duration,
    user_agent: Option<String>,
    no_proxy: bool,
}

impl ClientConfig {
    /// A config with the connect timeout and the total (whole request) timeout.
    #[must_use]
    pub fn new(connect_timeout: Duration, total_timeout: Duration) -> Self {
        Self {
            connect_timeout,
            total_timeout,
            user_agent: None,
            no_proxy: false,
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
}

/// The `User-Agent` sent when none is configured.
pub const DEFAULT_USER_AGENT: &str = concat!("keel/", env!("CARGO_PKG_VERSION"));

/// Build the client.
///
/// # Errors
///
/// The builder error (for example a TLS backend that cannot start); it is never swallowed into a default client
/// that would lose the timeouts.
pub fn client(config: &ClientConfig) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(config.connect_timeout)
        .timeout(config.total_timeout)
        .user_agent(config.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT));
    if config.no_proxy {
        builder = builder.no_proxy();
    }
    builder.build()
}

/// The error without its URL, for logs: the URL can carry a token or a query with personal data.
#[must_use]
pub fn strip_url(error: reqwest::Error) -> reqwest::Error {
    error.without_url()
}
