//! `keel`: the basics every evocaslab web service needs, with the practices asserted by tests.
//!
//! | Module | Feature | What |
//! | --- | --- | --- |
//! | [`clock`] | always | `Clock` trait, `SystemClock`, settable `FixedClock` |
//! | `data_version` | `data-version` | a text that changes with every committed write, for `304` before the work |
//! | `demo_data` | `demo-data` | named sets, stable ids and checked removal in PostgreSQL |
//! | `entity` | `entity` | limits and validators of names, descriptions, icons and colours; a name's comparison key |
//! | [`shutdown`] | `shutdown` | a future for ctrl-c and SIGTERM, a bounded drain |
//! | [`telemetry`] | `telemetry` | tracing init, journald style, request ids; OTLP span export with `otlp` |
//! | [`error`] | `axum` | the `{code, detail, fields}` error body, `Retry-After`, no leaked 500 detail |
//! | [`health`] | `axum` | liveness and readiness responses |
//! | `idempotency` | `idempotency` | the `Idempotency-Key` layer: a repeated request creates nothing twice |
//! | [`guard`] | `axum` | CSRF / Origin check for unsafe methods, security response headers, `Host` allow-list |
//! | [`delivery`] | `delivery` | compression, `no-store` by default, `304` for marked reads, long-lived hashed files |
//! | [`config`] | always | `Secret`, `NAME` / `NAME_FILE` loading, deprecated-name fallback, URL validation |
//! | [`fs`] | always | `atomic_write` (temp file, fsync, rename) |
//! | [`http`] | `client` | a `reqwest` client with required timeouts and no redirects, a capped body read, `strip_url` |
//! | [`proxy_identity`] | `proxy-identity` | proxy identity types, `Provider` trait, header-stripping tower layer, Tailscale Serve, Cloudflare Access (`cloudflare-access`) |
//! | [`window`] | always | `FixedWindows`, counts per key in fixed time windows |
//! | [`ids`] | `ids` | sortable `UUIDv7` ids: one generator, one parser |
//! | `overload` | `overload` | a maximum of requests in progress and a request timeout; refuses at once with 503 and `Retry-After` |
//! | `catch_panic` | `catch-panic` | a panicking handler answers 500 in the error body |
//! | `baseline` | `baseline-test` | a test helper: panic, body limit, timeout and request id of a service's layer stack |
//!
//! Each practice of the org's `web-api` and `observability-and-incidents` pages is a test in `tests/practices.rs`.
#![deny(missing_docs)]

#[cfg(feature = "baseline-test")]
pub mod baseline;
#[cfg(feature = "catch-panic")]
pub mod catch_panic;
pub mod clock;
pub mod config;
#[cfg(feature = "data-version")]
pub mod data_version;
#[cfg(feature = "delivery")]
pub mod delivery;
#[cfg(feature = "demo-data")]
pub mod demo_data;
#[cfg(feature = "entity")]
pub mod entity;
#[cfg(feature = "axum")]
pub mod error;
pub mod fs;
#[cfg(feature = "axum")]
pub mod guard;
#[cfg(feature = "axum")]
pub mod health;
#[cfg(feature = "client")]
pub mod http;
#[cfg(feature = "idempotency")]
pub mod idempotency;
#[cfg(feature = "ids")]
pub mod ids;
#[cfg(feature = "overload")]
pub mod overload;
#[cfg(feature = "proxy-identity")]
pub mod proxy_identity;
#[cfg(feature = "shutdown")]
pub mod shutdown;
#[cfg(feature = "telemetry")]
pub mod telemetry;
pub mod window;
