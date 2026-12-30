# Use cases

Who uses keel and for what. keel is a library: its user is the developer of a Rust web service that links it, and
each use case below names the module and the cargo feature that serves it. The architecture is in
[ARCHITECTURE.md](../ARCHITECTURE.md); each promise here is asserted by a test in `tests/practices.rs`.

| As a service developer, I want to ... | So that ... | keel gives (feature) |
| --- | --- | --- |
| inject the current time instead of reading the system clock | tests can set and advance time | `clock::Clock`, `SystemClock`, `FixedClock` (always) |
| load a secret from `NAME` or `NAME_FILE`, and validate a base URL | a secret never shows in a log and a bad URL fails at start | `config::Secret`, `env_or_file`, `first_set`, `validated_url` (always) |
| write a file so a crash never leaves it half written | readers see the old or the new content, never a mix | `fs::atomic_write` (always) |
| stop on ctrl-c or SIGTERM and wait a bounded time for running work | a deploy or restart drops no request and never hangs | `shutdown::signal`, `drain` (`shutdown`) |
| set up logging in one call and carry a safe request id | logs are filtered by `RUST_LOG` and a request can be traced | `telemetry::init`, `request_id` (`telemetry`); spans to a collector: `telemetry::init_with_otlp` (`otlp`) |
| answer errors with one JSON body | clients parse `{code, detail, fields}` and a 500 leaks nothing | `error::ApiError` (`axum`) |
| expose liveness and readiness routes | the orchestrator restarts a dead process and waits for a ready one | `health::liveness`, `readiness` (`axum`) |
| refuse unknown hosts, cross-site writes and missing security headers | the service is safe behind a proxy and in a browser | `guard::AllowedHosts`, `CsrfGuard`, `SecurityHeaders` (`axum`) |
| send fewer bytes without storing private data | pages and lists load faster, and a cache never keeps what it should not | `delivery::apply`, `revalidate`, `immutable`, `shell`, `secret`, `VersionTag`, `Caller` (`delivery`) |
| call another HTTP service with timeouts and no redirects by default, and cap a body when asked | a slow or redirecting upstream never harms the service; an oversized body is refused where it is read with `read_capped` (`bytes`, `text`, `json` stay unlimited) | `http::client`, `ClientConfig`, `read_capped`, `strip_url` (`client`) |
| bound what requests without a session can write | a flood fills neither the database nor the log | `window::FixedWindows` (always) |
| verify proxy-terminated identity and strip spoofable headers | forged headers from untrusted peers are dropped | `proxy_identity` (`proxy-identity`) |

| keep uploaded files behind one interface, checked before they are served | tests run in memory and production uses an S3-compatible store | `blob::BlobStore`, `MemoryStore`, `sweep_staging` (`blob`), `S3Store` (`blob-s3`) |

## Not a use case

- Domain logic, databases, schemas or a web framework of its own: keel holds mechanisms only (see the README table
  "Words inside the library and in callers").
- Running on its own: keel has no binary, no service and no data.
