# keel

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/generated/wordmark-dark.svg">
  <img alt="keel logo" src="brand/generated/wordmark.svg" height="56">
</picture>

The small mechanisms every Rust web service needs to run well: an injectable clock, graceful shutdown, secrets in
config, atomic file writes, tracing setup, JSON errors, health routes, CSRF and security-header guards, an HTTP
client with required timeouts, fixed-window counters and a blob store port for uploaded files. You turn on the parts
you need as features and plug them into your own [axum](https://github.com/tokio-rs/axum) app. No framework, database
or schema by default; only the opt-in `idempotency-postgres` feature brings a table:
[why, and when not to use it](WHY.md). Part of [evocaslab](https://github.com/evocaslab).

<!-- dossier:readme-badges:start -->

[![CI](https://github.com/evocaslab/keel/actions/workflows/check.yml/badge.svg)](https://github.com/evocaslab/keel/actions/workflows/check.yml) [![Release](https://img.shields.io/github/v/tag/evocaslab/keel?sort=semver&label=release)](https://github.com/evocaslab/keel/tags) [![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](https://github.com/evocaslab/keel/blob/HEAD/LICENSE) ![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue)

<!-- dossier:readme-badges:end -->

Status: beta. Releases are tagged, and while the version is `0.x` a minor release may break the API.

## Install

From [crates.io](https://crates.io/crates/evocaslab-keel), for versions published there (the first is 0.6.1):

```toml
[dependencies]
keel = { version = "0.12.0", package = "evocaslab-keel", features = ["shutdown", "telemetry", "axum", "client"] }
```

Or a git dependency pinned to a tag, never a branch (`Cargo.lock` records the commit):

```toml
[dependencies]
keel = { git = "https://github.com/evocaslab/keel", tag = "v0.12.0", package = "evocaslab-keel", features = ["shutdown", "telemetry", "axum", "client"] }
```

From v0.6.0 the package is named `evocaslab-keel` (the import stays `keel`), so the line carries
`package = "evocaslab-keel"`; up to v0.5.1 it is named `keel`.

Features: `blob` (async-trait, bytes, futures, sha2), `blob-s3` (blob, object_store), `testkit` (blob), `ids` (uuid), `shutdown` (tokio), `telemetry` (tracing), `otlp` (span export; implies `telemetry`), `axum` (error, health, guard), `client` (reqwest with rustls), `proxy-identity` (axum, tower, tracing), `cloudflare-access` (proxy-identity, client, jsonwebtoken), `delivery` (axum, sha2, tower-http, tracing), `idempotency` (axum, sha2, tower), `idempotency-postgres` (idempotency, sqlx), `demo-data` (sha2, sqlx), `overload` (axum, http-body, tokio), `catch-panic` (axum, tower-http), `baseline-test` (axum, serde_json, tokio, tower; for dev-dependencies). `config`, `fs` and `window` need none.

## Use

A service with health routes, security headers, CSRF protection and a clean stop on ctrl-c or SIGTERM. The whole program
is [examples/service.rs](examples/service.rs); besides keel it needs `axum` and `tokio`.

```rust,ignore
keel::telemetry::init("info")?;

let app = Router::new()
    .route("/live", get(|| async { liveness() }))
    // Ask your own database here; a failed check answers 503 with its name.
    .route("/ready", get(|| async { readiness(&[Check::new("database", true)]) }))
    .layer(from_fn_with_state(SecurityHeaders::new(), guard::security_headers))
    .layer(from_fn_with_state(CsrfGuard::new(), guard::csrf));

let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
axum::serve(listener, app).with_graceful_shutdown(keel::shutdown::signal()).await?;
```

In logic that depends on time, take a `Clock`, so that a test can set it:

```rust
use keel::clock::{Clock, FixedClock};
let clock = FixedClock::new(time::OffsetDateTime::UNIX_EPOCH);
clock.advance(time::Duration::seconds(30));
assert_eq!(clock.unix_seconds(), 30);
```

Each web API behaviour the library promises is asserted by a test in `tests/practices.rs`.

| Module | Feature | What |
| --- | --- | --- |
| `clock` | always | `Clock` trait, `SystemClock`, settable `FixedClock` (inject it, never call the system time in logic) |
| `ids` | `ids` | `new_id()` (`UUIDv7`, increasing within a process), `parse_id(text)` (hyphenated form only, version 7 only); an id dates itself and is not a secret. |
| `shutdown` | `shutdown` | `signal()` completes on ctrl-c or SIGTERM; `drain(work, limit)` bounds the wait |
| `telemetry` | `telemetry` | `init(default_filter)` (`RUST_LOG`, journald style without timestamps), `request_id` (safe client id or random), `request_id_from(x_request_id, traceparent)` (valid `X-Request-Id`, else W3C `traceparent` trace-id, else random); feature `otlp`: `init_with_otlp` (span export, below) |
| `error` | `axum` | `ApiError` answers `{code, detail, fields?, request_id?}`, `with_request_id`, `Retry-After` on 429, a 500 logs its cause and leaks nothing |
| `delivery` | `delivery` | `apply(router)`: gzip and brotli, and `no-store` unless a route opts in: `revalidate` (`ETag`, `304`), `immutable` (hashed build files), `shell` (`index.html`), `secret` (never stored, never compressed); event streams stay untouched |
| `demo_data` | `demo-data` | `Registry` of named fixtures, `stable_id` and transactional PostgreSQL `remove` with per-table counts. Use nullable `origin text` (NULL for real rows, set name for demo rows). Pass every affected table, children first. |
| `idempotency` | `idempotency` | `Idempotency` + `apply`: an `Idempotency-Key` layer, so a repeated unsafe request gets the first answer (422 on another body, 409 while the first runs); the app inserts `Caller`; `Store` trait, bounded `MemoryStore`, `PostgresStore` (feature `idempotency-postgres`), `assert_twice_is_once` for tests; [docs/idempotency.md](docs/idempotency.md) |
| `overload` | `overload` | `Overload::new(max, timeout)` + `apply`: over the limit 503 with `Retry-After` at once, exempt health paths, `refused()` for a metric; an open stream keeps its place; [docs/overload.md](docs/overload.md) |
| `catch_panic` | `catch-panic` | `apply(router)`: a panicking handler answers 500 `internal` in the error body, the message goes to the log only |
| `baseline` | `baseline-test` | `Baseline::new(max_body, timeout).assert(layers)`: a test that the real layer stack holds the baseline ([below](#test-the-layer-stack-feature-baseline-test)) |
| `health` | `axum` | `liveness()` (no dependency touched), `readiness(&checks)` (503 and the check names, never the failure text) |
| `config` | always | `Secret<T>` (Debug/Display print `Secret(..)`), `env_or_file(get, name, strict_perms)` (`NAME` or `NAME_FILE`, never both, trimmed), `first_set(get, names)` (deprecated-name fallback, returns the name used), `validated_url` (absolute http(s), no credentials/query/fragment); loaders take a lookup closure, no process env |
| `fs` | always | `atomic_write(path, bytes, Mode)`: temp file in the same folder (mode at creation), fsync, rename, folder fsync; temp removed on error; a symlink at the target is replaced, not followed |
| `http` | `client` | `client(&ClientConfig::new(connect, total))` with required timeouts and no redirects (`same_origin_redirects()` allows them), `https_only`, `streaming(connect, idle)`, `keel/<version>` user agent, optional `no_proxy`; returns `Result`; `read_capped(response, limit)` refuses a longer body; `strip_url(error)` for logs |
| `guard` | `axum` | `AllowedHosts` + `allowed_hosts` (`Host` allow-list, empty = any, case-insensitive, port compared unless `ignore_port`, 421 `host_not_allowed`), `CsrfGuard` + `csrf` (unsafe methods: Origin host = Host, `Sec-Fetch-Site`, optional required header, `allow_origins` for extra accepted origins behind a Host-rewriting proxy; 403 `csrf_rejected`), `SecurityHeaders` + `security_headers` (nosniff, frame DENY, referrer policy, CSP, optional HSTS; set only if absent) |
| `blob` | `blob` | `BlobStore` (put, copy, ranged get, head, delete, list, exists), `BlobKey`, `BlobDigest`, `ByteRange`, `capped`, `MemoryStore`, `sweep_staging`; `S3Store` (`blob-s3`), `testkit::contract` (`testkit`), `backup` (manifest export and import), `media` (magic-byte type, image metadata strip). Not in a released version yet |
| `window` | always | `FixedWindows::new(length, clock)`: `hit(key)` returns the count in the key's window (write the first N, say once that the rest are dropped), `within(key, limit)` refuses a full window with the time left; in memory, keys from a bounded set; not a client throttle |
| `proxy_identity` | `proxy-identity` | `VerifiedProxyIdentity`, `Verdict::{Absent, Verified, Denied}`, `Provider`, `StripIdentityHeadersLayer` (drops all spoofable identity headers), `ProxyIdentityLayer`, `TailscaleServe` (loopback listener + loopback peer only), `CloudflareAccess` (feature `cloudflare-access`: Access JWT checked against the team JWKS, cached, refetch on unknown `kid` via `authenticate_async`; empty `sub` = `Service`; `CloudflareAccessConfig` empty `aud` = off); `matches()` is exact whole-address lowercase only |

### Test the layer stack (feature `baseline-test`)

Keep the layers in one function that `main` and a test both call, and turn the feature on for tests only:

```toml
[dev-dependencies]
keel = { version = "0.12.0", package = "evocaslab-keel", features = ["baseline-test"] }
```

```rust,ignore
#[tokio::test(start_paused = true)]
async fn the_stack_holds_the_baseline() {
    // `layers` is `fn layers(router: Router) -> Router`; the numbers are the service's own.
    Baseline::new(64 * 1024, Duration::from_secs(30)).assert(layers).await;
}
```

The helper adds probe routes under `/_keel_baseline/` inside `layers` and fails when a panic does not answer 500 with
the error body, a body over the limit does not answer 413, a handler that never answers is not cut off in time (408,
503 or 504), or an answer has no `x-request-id`. A stack that refuses a request without `Host`, `Origin` or a token
gets it from `.header(name, value)`. The clock is paused, so a layer that waits for real I/O needs a test state.
`baseline` is in the releases from 0.12.0.

### Ban the raw HTTP constructors (feature `client`)

To make `keel::http::client` the only way to build a client, copy these lines into the app's `clippy.toml`:

```toml
disallowed-methods = [
    { path = "reqwest::Client::new", reason = "build the client with keel::http::client (no redirects, timeouts)" },
    { path = "reqwest::Client::builder", reason = "build the client with keel::http::client (no redirects, timeouts)" },
    { path = "reqwest::ClientBuilder::new", reason = "build the client with keel::http::client (no redirects, timeouts)" },
    { path = "reqwest::get", reason = "build the client with keel::http::client (no redirects, timeouts)" },
    { path = "reqwest::blocking::Client::new", reason = "build the client with keel::http::client (no redirects, timeouts)", allow-invalid = true },
    { path = "reqwest::blocking::Client::builder", reason = "build the client with keel::http::client (no redirects, timeouts)", allow-invalid = true },
    { path = "reqwest::blocking::ClientBuilder::new", reason = "build the client with keel::http::client (no redirects, timeouts)", allow-invalid = true },
    { path = "reqwest::blocking::get", reason = "build the client with keel::http::client (no redirects, timeouts)", allow-invalid = true },
    { path = "reqwest::Response::bytes", reason = "read the body with keel::http::read_capped (size limit)" },
    { path = "reqwest::Response::text", reason = "read the body with keel::http::read_capped (size limit)" },
    { path = "reqwest::Response::text_with_charset", reason = "read the body with keel::http::read_capped (size limit)", allow-invalid = true },
    { path = "reqwest::Response::json", reason = "read the body with keel::http::read_capped (size limit)", allow-invalid = true },
]
```

The size limit is not a client default: without the last four lines `.bytes()`, `.text()` and `.json()` read a body
of any size.

Run clippy with `-D warnings` so a hit fails. The lint matches exact paths, so it cannot ban the `Default` impls of the
clients and builders. `allow-invalid` is for apps without reqwest's `blocking` feature; keel has no blocking client, so
an app that needs one keeps one `#[expect(clippy::disallowed_methods, reason = "..")]` helper.

### Uploaded files (feature `blob`)

`blob::BlobStore` is where the bytes of uploaded files live; the service keeps owner, name, type and quota in its own
database. A key is in one of three areas: `staging` (still arriving), `quarantine` (waiting for the service's checks),
`published` (served). Published content is addressed by its sha256.

```rust,ignore
let staging = BlobKey::new(Area::Staging, &upload_id)?;
let stored = store.put(&staging, capped(body, MAX_UPLOAD)).await?; // nothing is written past the cap
// ... checks ...
store.copy(&staging, &BlobKey::published(&stored.digest)).await?;
store.delete(&staging).await?;
```

- `MemoryStore` is for tests. `S3Store` (feature `blob-s3`) takes an `S3Config`; give the bucket an
  `AbortIncompleteMultipartUpload` lifecycle rule.
- `sweep_staging(&store, &clock, Duration::DAY)` on a timer removes abandoned uploads.
- An implementation of your own passes `blob::testkit::contract(&store).await` (feature `testkit`).
- `blob::backup::export(&store, &Area::ALL, dir)` writes `blobs/<sha256>` and a `manifest`; `import(&store, dir)` puts
  them back and refuses a damaged blob; `Manifest::missing(row_keys)` names rows the export does not cover.
- `blob::media::sniff` reads a type from magic bytes; `strip_image_metadata(bytes, ImageCaps { .. })` rewrites a JPEG,
  PNG or WebP without EXIF, XMP or text (the orientation stays), within your byte and pixel caps.
- keel's S3 test runs when `KEEL_BLOB_S3_ENDPOINT` is set (bucket and keys: the head of `tests/blob.rs`), otherwise it
  says `SKIPPED`.

### Span export (feature `otlp`)

`telemetry::init_with_otlp(default_filter, service_name)` does what `init` does and also sends tracing spans over
OTLP/HTTP (protobuf). It is off until an endpoint is set. Hold the guard until `main` ends: its drop sends the queued
spans and waits at most 5 seconds.

```rust,ignore
let _telemetry = keel::telemetry::init_with_otlp("info", "my-api")?; // not `let _ =`
```

For OpenObserve the endpoint is `<base>/api/<organization>` (keel appends `/v1/traces`) and the header is Basic
authorization, the base64 of `email:password` or of the ingestion user and token:

```bash
OTEL_EXPORTER_OTLP_ENDPOINT=http://openobserve:5080/api/default
OTEL_EXPORTER_OTLP_HEADERS="authorization=Basic%20dXNlckBleGFtcGxlLmNvbTp0b2tlbg=="
```

`%20` is the space of `Basic xxx`. A literal space works too (`authorization=Basic dXNl...`), but then the value needs
quotes in a shell or `.env` file that wants them; in a systemd unit write `Environment="OTEL_..=authorization=Basic xxx"`,
or double the percent sign (`Basic%%20xxx`), which systemd otherwise reads as a specifier. Several headers are
separated by commas. An empty value counts as unset. `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` (the full URL, nothing
appended) and `OTEL_EXPORTER_OTLP_TRACES_HEADERS` win over the general names.

What leaves the process: spans of level `INFO` and above, whatever `RUST_LOG` says, never log events. Span names and
span fields are sent, including the arguments `#[tracing::instrument]` records, so `skip` the ones that must stay.
A bad endpoint or header is one warning and no export; a collector that is down or refuses is logged by the
`opentelemetry_sdk` target and never fails the service.

### More

API: [docs.rs](https://docs.rs/evocaslab-keel) or `cargo doc --open`. Who uses which module, and why: [docs/use-cases.md](docs/use-cases.md); each goal with
its test: [docs/user-stories.md](docs/user-stories.md); decisions: [docs/decisions/](docs/decisions/README.md).

## Docs map

- [WHY.md](WHY.md): why keel and not a framework or a copy.
- [ARCHITECTURE.md](ARCHITECTURE.md): modules, features and boundaries.
- [docs/use-cases.md](docs/use-cases.md), [docs/user-stories.md](docs/user-stories.md): who uses what, and the tests.
- [docs/decisions/](docs/decisions/README.md): decision records.
- [CHANGELOG.md](CHANGELOG.md): changes between versions.
- [SECURITY.md](SECURITY.md): supported versions and private vulnerability reporting.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to contribute.
- [docs/brand.md](docs/brand.md): name, tagline and look.
- [docs/idempotency.md](docs/idempotency.md): when to use an idempotency key, and its limits.

## Use with AI agents

The repo ships one agent skill, [skills/keel/SKILL.md](skills/keel/SKILL.md): when an agent should reach for a keel
module instead of writing its own, how to add the dependency pinned to a tag, and which module covers what. It runs
no scripts and fetches nothing. Copy the `skills/keel` folder into your agent's skills directory (for Claude Code,
`.claude/skills/`) to use it. keel has no CLI; the API contract is the rustdoc (`cargo doc --open`) and
[CHANGELOG.md](CHANGELOG.md). This repo's own rules for agents are in [AGENTS.md](AGENTS.md).

## Words inside the library and in callers

keel is a shared kernel of small mechanisms,
not a domain: it knows no business concept, and the same word can mean more in a caller.

| Word | In keel | In a caller |
| --- | --- | --- |
| id (`ids`) | a `UUIDv7`: a sortable key that shows when it was made | which record it names, and who may read that record |
| `Secret` | any value whose `Debug` and `Display` print `Secret(..)` | an API key, a token, a password: the caller decides what is secret |
| `Check` (health) | a named pass or fail result for `/ready` | one dependency of the service (database, queue, disk) and how it is probed |
| `ApiError` | the `{code, detail, fields}` body and its status | the caller's own error codes and when to raise them |
| `HttpUrl` | an absolute http(s) URL without credentials, query or fragment | a configured base URL of one external system |
| host (`AllowedHosts`) | a `Host` header value compared as text | which public names the deployment answers to |
| request id | 1 to 64 characters of `A-Z a-z 0-9 . _ -`, safe to log | the id a caller threads through its own logs and calls |
| blob, `BlobKey` | bytes under a validated key in an area | a file a user uploaded, with an owner, a name and a type |
| area (`staging`, `quarantine`, `published`) | a key prefix: arriving, waiting, safe to serve | which checks move a blob on, and who may read it |
| key (`FixedWindows`) | any hashable value that is counted apart from others | what is being bounded: one kind of event, one record, everything at once |
| `Origin`, set, key (`demo_data`) | real or named demo data, a group of fixtures and a stable row key within it | set names, fixtures, table order and insert statements |
| `Caller`, key (`idempotency`) | an opaque text that separates keys; the `Idempotency-Key` header value | who counts as one caller: a user, a tenant and a user, an API client |
| limit, exempt path (`overload`) | how many requests are in progress at once, and paths never refused | the number (from a load measurement), the timeout, which routes are health routes |
| window, limit | a stretch of time from a key's first call, and a count in it | how long and how many, chosen per use |
| `VerifiedProxyIdentity` | a proxy-verified principal (`provider`, `kind`, `subject`, `email`, `name`) | which local account or role it maps to |

The library owns the format and the safe default; the caller owns the meaning and the values. Nothing here is split:
this is one crate with feature flags, and a word that needs caller meaning stays a parameter.

## Upgrading

1. Change `version` (crates.io) or `tag = "vX.Y.Z"` (git) in the consumer's `Cargo.toml`, run `cargo update -p evocaslab-keel` (`-p keel` for
   v0.5.1 and older).
2. Read [CHANGELOG.md](CHANGELOG.md) between the two tags, the __Migration__ lines first.
3. Run the consumer's gate and its compatibility test; if red, stay on the old tag and file an item.

A fix needed in the library is a branch here and a new patch release, never a `[patch]` in the consumer.

## Develop

```bash
just setup-all   # tools, hooks (needs rustup; cargo-deny, cargo-shear, and optionally cargo-semver-checks via `cargo install --locked`)
just q-fast      # edit loop
just q-check     # full gate: fmt, clippy -D warnings, doc, tests, cargo-deny, script checks
just release X.Y.Z        # clean main, green gate (local record or CI on this commit): tag vX.Y.Z (`push` pushes)
```

crates.io shows `README.registry.md`, a generated copy of this file with absolute links to the tag of the current
version. After a README or version change, rewrite it (the gate's `dossier` hooks fail until then):

```bash
uvx --from evocaslab-dossier==0.10.0 dossier registry --write
```

CI: `.github/workflows/check.yml` runs `just q-check` on every push to `main` and every pull request;
`.github/workflows/release.yml` calls the org's reusable
[rust-lib-release](https://github.com/evocaslab/.github#release-kit) workflow: for a `v*` tag it runs fmt, clippy and
the tests, publishes the crate to crates.io from the environment `crates-io` while the repo variable `PUBLISH_CRATES`
is `true` (the secret `CARGO_REGISTRY_TOKEN` while it exists, trusted publishing otherwise), then creates the GitHub
release with the `CHANGELOG.md` section of the version. For an existing tag:
`gh workflow run release.yml --ref vX.Y.Z`.

The public API is the exported items, the cargo features and the config keys. `just q-semver` checks it against the
last tag with `cargo-semver-checks`; `just release` runs it too. Tags are never moved or deleted.

## Needs

Generated from `needs.yaml` (`needs render`).

<!-- needs:begin (generated by scripts/needs.py render; do not edit) -->
| Need | Contexts | Level | Why |
| --- | --- | --- | --- |
| `git` (tool) | develop, ci, release | required | version control and worktrees |
| `uv` (tool) | develop, test, ci | required | runs the Python tools, helper scripts and the hooks |
| `python` (tool) | develop, test, ci | required | the interpreter uv installs for the gate scripts |
| `just` (tool) | develop, test, ci, release | required | every command is a recipe |
| `prek` (tool) | develop, ci | required | runs the gate hooks (.pre-commit-config.yaml) |
| `cargo` (tool) | develop, test, ci, release | required | builds, lints and tests the crate |
| `docker` (tool) | develop, test, ci, release | required | the demo-data and PostgresStore tests start a throwaway PostgreSQL (scripts/quality/with-postgres.sh) |
| `cargo-deny` (tool) | develop, ci | required | the gate checks advisories, licenses and sources (cargo deny check) |
| `cargo-shear` (tool) | develop, ci | required | the gate fails on an unused dependency (cargo shear) |
| `cargo-semver-checks` (tool) | develop, release | optional | catches an accidental API break against the last tag |
| `node` (tool) | develop | optional | the markdownlint hook runs on Node |
| `gh` (tool) | develop, release | required | pull requests and issues and registry clones |
| `tmux` (tool) | develop | optional | hosts the Claude Code sessions (just cc-1) |
| `claude` (tool) | develop | optional | Claude Code is the agent that works in this repo |
| `KEEL_BLOB_S3_ENDPOINT` (env) | test | optional | an S3-compatible server for the blob contract test |
| `crates.io,static.crates.io,github.com` (network) | develop, test, ci, release | required | the first build fetches crates and the advisory db; releases push a tag |
<!-- needs:end -->

## How this is built

Most of this code and documentation is written by AI coding agents (Claude Code and others) under the maintainer's
direction. Changes pass the repository's automated checks before they land: tests, lints, secret and dependency scans.
Not every line is reviewed by a person. The working rules are in
[AGENTS.md](AGENTS.md).

## License

Licensed under either of the Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) or the MIT license
([LICENSE-MIT](LICENSE-MIT)), at your option (SPDX: `MIT OR Apache-2.0`). Documentation: CC BY 4.0. The name is not licensed; see
[TRADEMARKS.md](TRADEMARKS.md). Contributions: [CONTRIBUTING.md](CONTRIBUTING.md) (DCO sign-off, no CLA).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as
defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
