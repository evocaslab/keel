//! Tracing setup and request ids.

use std::fmt;

use tracing_subscriber::EnvFilter;

/// Where the log lines go, which decides whether they carry their own timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Timestamp, level and message (a terminal, a file, a container log).
    Plain,
    /// No timestamp: journald adds its own (use when `JOURNAL_STREAM` is set).
    Journald,
}

impl Style {
    /// `Journald` when `journal_stream` (the value of `JOURNAL_STREAM`) is present, else `Plain`.
    #[must_use]
    pub fn detect(journal_stream: Option<&str>) -> Self {
        if journal_stream.is_some_and(|v| !v.is_empty()) {
            Self::Journald
        } else {
            Self::Plain
        }
    }
}

/// The filter for `rust_log` (the value of `RUST_LOG`), or `default` when it is absent or does not parse.
///
/// A broken `RUST_LOG` must not silence the service, so it falls back instead of failing.
#[must_use]
pub fn filter(rust_log: Option<&str>, default: &str) -> EnvFilter {
    rust_log
        .filter(|v| !v.trim().is_empty())
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(default))
}

/// Install the global subscriber. Call once, first thing in `main`.
///
/// `RUST_LOG` and `JOURNAL_STREAM` are read from the environment; `default` is the filter when
/// `RUST_LOG` is unset (for example `"info,my_api=debug"`).
///
/// # Errors
///
/// Returns [`InitError`] when a global subscriber is already installed.
pub fn init(default: &str) -> Result<(), InitError> {
    let filter = filter(std::env::var("RUST_LOG").ok().as_deref(), default);
    let style = Style::detect(std::env::var("JOURNAL_STREAM").ok().as_deref());
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let result = match style {
        Style::Plain => builder.try_init(),
        Style::Journald => builder.without_time().with_ansi(false).try_init(),
    };
    result.map_err(|_| InitError)
}

/// A global tracing subscriber was already installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InitError;

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a global tracing subscriber is already installed")
    }
}

impl std::error::Error for InitError {}

/// The longest request id kept from a client.
pub const REQUEST_ID_MAX: usize = 64;

/// A request id: the client's `X-Request-Id` when it is short and plain, else a fresh random one.
///
/// A client value is accepted only when it is 1 to [`REQUEST_ID_MAX`] characters of `A-Z a-z 0-9 . _ -`, so it
/// can be logged and echoed in a header without escaping (no log injection, no header splitting).
#[must_use]
pub fn request_id(header: Option<&str>) -> String {
    match header {
        Some(v) if is_valid_request_id(v) => v.to_owned(),
        _ => generate_request_id(),
    }
}

fn is_valid_request_id(v: &str) -> bool {
    (1..=REQUEST_ID_MAX).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// 128 random bits as 32 lower-case hex digits.
///
/// # Panics
///
/// Panics when the operating system has no random source, which no supported platform lacks.
#[must_use]
#[expect(
    clippy::expect_used,
    reason = "documented panic: no supported platform lacks a random source"
)]
pub fn generate_request_id() -> String {
    use fmt::Write as _;
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).expect("operating system random source");
    bytes.iter().fold(String::with_capacity(32), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}
