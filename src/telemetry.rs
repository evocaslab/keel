//! Tracing setup and request ids.
//!
//! With the cargo feature `otlp`, `init_with_otlp` also exports spans over OTLP/HTTP.

use std::fmt;

use tracing_subscriber::EnvFilter;

#[cfg(feature = "otlp")]
pub use otlp::{OtlpGuard, init_with_otlp};

/// OTLP/HTTP span export (feature `otlp`).
#[cfg(feature = "otlp")]
mod otlp {
    use std::collections::HashMap;

    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_otlp::{Protocol, SpanExporter, WithExportConfig, WithHttpConfig};
    use opentelemetry_sdk::Resource;
    use opentelemetry_sdk::trace::SdkTracerProvider;
    use reqwest::header::{HeaderName, HeaderValue};
    use tracing::Level;
    use tracing::level_filters::LevelFilter;
    use tracing_subscriber::Layer;
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    use super::{InitError, Style, env_var, filter, init};

    /// Keeps the span exporter alive; dropping it sends the queued spans and stops the exporter.
    ///
    /// Hold it until the end of `main` (`let _telemetry = ...`, not `let _ = ...`). The drop blocks
    /// the calling thread for at most 5 seconds when the collector does not answer.
    #[derive(Debug)]
    #[must_use = "dropping the guard stops the span export"]
    pub struct OtlpGuard {
        provider: Option<SdkTracerProvider>,
    }

    impl OtlpGuard {
        /// Whether spans are exported: `false` with no endpoint or a bad configuration.
        #[must_use]
        pub fn is_exporting(&self) -> bool {
            self.provider.is_some()
        }
    }

    impl Drop for OtlpGuard {
        fn drop(&mut self) {
            if let Some(provider) = self.provider.take()
                && provider.shutdown().is_err()
            {
                tracing::warn!("OTLP exporter did not shut down cleanly; some spans may be lost");
            }
        }
    }

    /// [`init`], plus span export over OTLP/HTTP (protobuf) when an endpoint is set.
    ///
    /// Read from the environment, an empty value counting as unset:
    ///
    /// - `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` (the full URL), else `OTEL_EXPORTER_OTLP_ENDPOINT`
    ///   (a base URL, `/v1/traces` is appended). With neither, this is exactly [`init`] and no
    ///   thread is started.
    /// - `OTEL_EXPORTER_OTLP_TRACES_HEADERS`, else `OTEL_EXPORTER_OTLP_HEADERS`: `name=value` pairs
    ///   separated by commas. Values are percent-decoded, so `authorization=Basic%20dXNlcg==` and
    ///   `authorization=Basic dXNlcg==` send the same header.
    /// - The other `OTEL_*` variables of the OpenTelemetry SDK (timeout, batch, sampler,
    ///   resource attributes) as it defines them. `service_name` wins over `OTEL_SERVICE_NAME`.
    ///
    /// Only spans of level `INFO` and above are exported, whatever `RUST_LOG` says; `RUST_LOG`
    /// keeps filtering the log lines. Log events are never exported. Span names and **span fields
    /// are exported**, including the arguments that `#[tracing::instrument]` records: skip those
    /// that must not leave the process.
    ///
    /// A bad endpoint or header is one warning and no export. A collector that is down or refuses
    /// is logged by the `opentelemetry_sdk` target and never fails the service.
    ///
    /// # Errors
    ///
    /// Returns [`InitError`] when a global subscriber is already installed.
    pub fn init_with_otlp(
        default_filter: &str,
        service_name: &str,
    ) -> Result<OtlpGuard, InitError> {
        let (provider, problem) = match config(env_var) {
            Ok(None) => (None, None),
            Ok(Some(config)) => match provider(config, service_name) {
                Ok(provider) => (Some(provider), None),
                Err(problem) => (None, Some(problem)),
            },
            Err(problem) => (None, Some(problem)),
        };
        let Some(provider) = provider else {
            init(default_filter)?;
            if let Some(problem) = problem {
                tracing::warn!("OTLP span export is off: {problem}");
            }
            return Ok(OtlpGuard { provider: None });
        };

        let log_filter = filter(env_var("RUST_LOG").as_deref(), default_filter);
        let style = Style::detect(env_var("JOURNAL_STREAM").as_deref());
        let lines = tracing_subscriber::fmt::layer();
        let lines = match style {
            Style::Plain => lines.with_filter(log_filter).boxed(),
            Style::Journald => lines
                .without_time()
                .with_ansi(false)
                .with_filter(log_filter)
                .boxed(),
        };
        // Spans only: an event may hold data that must not leave the process.
        let spans = filter_fn(|meta| meta.is_span() && *meta.level() <= Level::INFO)
            .with_max_level_hint(LevelFilter::INFO);
        let export = tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("keel"))
            .with_filter(spans);
        // On failure `provider` is dropped, which stops its thread.
        tracing_subscriber::registry()
            .with(lines)
            .with(export)
            .try_init()
            .map_err(|_| InitError)?;
        Ok(OtlpGuard {
            provider: Some(provider),
        })
    }

    #[derive(PartialEq, Eq)]
    struct Config {
        endpoint: String,
        headers: HashMap<String, String>,
    }

    /// The export settings from `get` (the environment), `None` without an endpoint.
    ///
    /// The error text never holds a value: an endpoint or a header may carry a credential.
    fn config(get: impl Fn(&str) -> Option<String>) -> Result<Option<Config>, &'static str> {
        let set = |name| get(name).filter(|v: &String| !v.trim().is_empty());
        let endpoint = if let Some(url) = set("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") {
            url.trim().to_owned()
        } else if let Some(base) = set("OTEL_EXPORTER_OTLP_ENDPOINT") {
            format!("{}/v1/traces", base.trim().trim_end_matches('/'))
        } else {
            return Ok(None);
        };
        if crate::config::validated_url(&endpoint).is_err() {
            return Err(
                "the endpoint must be an http(s) URL without credentials, query or fragment",
            );
        }
        let headers = set("OTEL_EXPORTER_OTLP_TRACES_HEADERS")
            .or_else(|| set("OTEL_EXPORTER_OTLP_HEADERS"))
            .map(|list| parse_headers(&list))
            .transpose()?
            .unwrap_or_default();
        Ok(Some(Config { endpoint, headers }))
    }

    /// `name=value,name=value`, values percent-decoded, as the OTLP exporter reads them.
    fn parse_headers(list: &str) -> Result<HashMap<String, String>, &'static str> {
        const BAD: &str = "a header in OTEL_EXPORTER_OTLP_HEADERS (or _TRACES_HEADERS) is not a valid name=value pair";
        list.split(',')
            .filter(|pair| !pair.trim().is_empty())
            .map(|pair| {
                let (name, value) = pair.split_once('=').ok_or(BAD)?;
                let (name, value) = (name.trim(), value.trim());
                let value = percent_decode(value).unwrap_or_else(|| value.to_owned());
                let valid = !value.is_empty()
                    && HeaderName::from_bytes(name.as_bytes()).is_ok()
                    && HeaderValue::from_str(&value).is_ok();
                valid.then(|| (name.to_owned(), value)).ok_or(BAD)
            })
            .collect()
    }

    fn percent_decode(value: &str) -> Option<String> {
        let mut parts = value.split('%');
        let mut bytes = parts.next()?.as_bytes().to_vec();
        for part in parts {
            let hex = part.get(..2)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            bytes.extend_from_slice(part.get(2..)?.as_bytes());
        }
        String::from_utf8(bytes).ok()
    }

    fn provider(config: Config, service_name: &str) -> Result<SdkTracerProvider, &'static str> {
        let exporter = SpanExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(config.endpoint)
            .with_headers(config.headers)
            .build()
            // The builder's error text may repeat the endpoint; it is not printed.
            .map_err(|_| "the exporter could not be built")?;
        let resource = Resource::builder()
            .with_service_name(service_name.to_owned())
            .build();
        Ok(SdkTracerProvider::builder()
            .with_resource(resource)
            .with_batch_exporter(exporter)
            .build())
    }

    #[cfg(test)]
    mod tests {
        use super::{Config, HashMap, config};

        fn from(pairs: &[(&str, &str)]) -> Result<Option<Config>, &'static str> {
            config(|name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        }

        fn parsed(pairs: &[(&str, &str)]) -> (String, HashMap<String, String>) {
            let Ok(Some(config)) = from(pairs) else {
                panic!("expected an export configuration");
            };
            (config.endpoint, config.headers)
        }

        #[test]
        fn empty_values_count_as_unset() {
            assert!(matches!(from(&[]), Ok(None)));
            assert!(matches!(
                from(&[
                    ("OTEL_EXPORTER_OTLP_ENDPOINT", ""),
                    ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "  "),
                    ("OTEL_EXPORTER_OTLP_HEADERS", "a=b"),
                ]),
                Ok(None)
            ));
            // An empty signal-specific value does not hide the general one.
            let (endpoint, headers) = parsed(&[
                ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", ""),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://o2:5080/api/default/"),
                ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", ""),
                ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=Basic abc=="),
            ]);
            assert_eq!(endpoint, "http://o2:5080/api/default/v1/traces");
            assert_eq!(headers["authorization"], "Basic abc==");
            let (_, headers) = parsed(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://o2"),
                ("OTEL_EXPORTER_OTLP_HEADERS", ""),
            ]);
            assert!(headers.is_empty());
        }

        #[test]
        fn empty_pairs_in_the_header_list_are_skipped() {
            let (_, headers) = parsed(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://o2"),
                ("OTEL_EXPORTER_OTLP_HEADERS", " , a=b,, "),
            ]);
            assert_eq!(headers.len(), 1);
            assert_eq!(headers["a"], "b");
        }

        #[test]
        fn the_traces_names_win_and_values_are_percent_decoded() {
            let (endpoint, headers) = parsed(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://general"),
                ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "https://own/traces"),
                ("OTEL_EXPORTER_OTLP_HEADERS", "x=general"),
                (
                    "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                    "authorization=Basic%20abc%3D%3D, stream-name = a%zz,",
                ),
            ]);
            assert_eq!(endpoint, "https://own/traces");
            assert_eq!(headers.len(), 2);
            assert_eq!(headers["authorization"], "Basic abc==");
            assert_eq!(headers["stream-name"], "a%zz");
        }

        #[test]
        fn a_bad_value_is_refused_without_repeating_it() {
            for (endpoint, headers) in [
                ("o2:5080", ""),
                // omma:ignore[rust-secret-literal] made-up value: the test asserts a URL with a password is refused
                ("http://user:hunter2@o2", ""),
                ("http://o2", "Basic hunter2"),
                ("http://o2", "authorization="),
                ("http://o2", "bad name=hunter2"),
                ("http://o2", "authorization=hunter2%0A"),
            ] {
                let Err(problem) = from(&[
                    ("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint),
                    ("OTEL_EXPORTER_OTLP_HEADERS", headers),
                ]) else {
                    panic!("accepted {endpoint} {headers}");
                };
                assert!(!problem.contains("hunter2"));
            }
        }
    }
}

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
    let filter = filter(env_var("RUST_LOG").as_deref(), default);
    let style = Style::detect(env_var("JOURNAL_STREAM").as_deref());
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let result = match style {
        Style::Plain => builder.try_init(),
        Style::Journald => builder.without_time().with_ansi(false).try_init(),
    };
    result.map_err(|_| InitError)
}

/// The only read of the process environment in this crate.
fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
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

/// A request id from request headers: a valid `X-Request-Id` wins, else the trace-id of a valid
/// version-00 W3C `traceparent` header, else a fresh random one.
///
/// `X-Request-Id` is validated by the same rule as [`request_id`]. A `traceparent` is accepted
/// only when it matches W3C Trace Context version `00`:
/// `00-<32 lower-case hex>-<16 lower-case hex>-<2 lower-case hex>` with neither the trace-id nor
/// the parent-id all zeros.
#[must_use]
pub fn request_id_from(x_request_id: Option<&str>, traceparent: Option<&str>) -> String {
    if let Some(id) = x_request_id.filter(|v| is_valid_request_id(v)) {
        return id.to_owned();
    }
    if let Some(trace_id) = traceparent.and_then(parse_trace_id) {
        return trace_id.to_owned();
    }
    generate_request_id()
}

fn is_valid_request_id(v: &str) -> bool {
    (1..=REQUEST_ID_MAX).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn parse_trace_id(traceparent: &str) -> Option<&str> {
    let mut parts = traceparent.trim().split('-');
    let version = parts.next()?;
    let trace_id = parts.next()?;
    let parent_id = parts.next()?;
    let trace_flags = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let valid = version == "00"
        && trace_id.len() == 32
        && parent_id.len() == 16
        && trace_flags.len() == 2
        && is_lower_hex(trace_id)
        && is_lower_hex(parent_id)
        && is_lower_hex(trace_flags)
        && trace_id.bytes().any(|b| b != b'0')
        && parent_id.bytes().any(|b| b != b'0');
    valid.then_some(trace_id)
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
