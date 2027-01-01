# Changelog

All notable changes to this library. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions: [SemVer](https://semver.org/) (breaking = major, minor while `0.x`).
Every major version carries a __Migration__ line: what a consumer changes to upgrade.

## [Unreleased]

DB: new table `keel_data_version` and functions `keel_data_version_*` (feature `data-version`).

### Added

- Feature `entity`: `entity::NAME_MAX`, `DESCRIPTION_MAX` and `ICON_NAME_MAX`, the validators
  `check_name`, `check_document_name`, `description`, `check_icon` and `colour`, and `name_key`, the comparison
  key under which names that differ only in case, width or spacing are the same. A name with a direction control,
  a line separator or a zero-width space is refused.
- Feature `data-version`: `data_version::DataVersion`, a text that changes with every committed write to the tables
  behind an answer. `computed` hashes the stored rows and needs no migration; `counted` and `counted_for` (one part,
  such as a tenant) read counters that triggers from keel's migration raise, for large tables. `SharedReads` runs one
  query for many pollers and never answers from before the call, so nobody misses their own write. `assert_covers`
  fails when an answer reads a table that the version does not cover, `assert_moves` when a write does not move it.
  `docs/data-version.md` has the measured costs and the limits.
- `delivery::View`, `VersionTag::of_view` and `VersionTag::or_read`: "no changes" before the work. The tag covers the
  address, permissions, language, build, schema and one version per source, and the slow read runs only when the tag
  is another one.
- `delivery::assert_no_changes_is_304`: a test that an unchanged read is a `304`, that a write shows, and that one
  person's tag is no use to another.

### Fixed

- `cloudflare-access`: a request dropped during a key fetch no longer leaves the keys empty for the refetch
  interval: the fetch finishes on its own task (`refresh` needs a tokio runtime).
- `demo_data::remove` checks every table name before it locks any, so a refused call leaves nothing locked.
- `config::env_or_file` with `strict_perms` checks the mode of the file it reads, not of the path before it.
- `error::ApiError::with_request_id`: passing an empty string no longer clears a request id that was already set.
- `health::readiness` with no checks answers `{"status":"ok","checks":[]}`, as documented; before, `checks` was
  missing. `health::liveness` is unchanged.

## [0.12.0] - 2026-12-30

DB: none.

### Added

- Feature `catch-panic`: `catch_panic::apply`, a panicking handler answers 500 `internal` in the error body instead of
  dropping the connection; the panic message goes to the log only.
- Feature `baseline-test` (for dev-dependencies): `baseline::Baseline` puts probe routes inside a service's real layer
  stack and checks the panic answer, the body limit (413), the request timeout and `x-request-id` on every answer.

## [0.11.0] - 2026-12-29

DB: none.

### Added

- Feature `overload`: `overload::Overload` and `overload::apply`, a maximum of requests in progress and a request
  timeout for axum. Over either, the answer is 503 with `Retry-After` in the error body; named paths are exempt; a
  response keeps its place until its body ends; `refused()` counts refusals. `docs/overload.md` says how to use it.

## [0.10.0] - 2026-12-28

DB: none.

### Added

- The `demo-data` feature provides named fixtures, stable ids and PostgreSQL removal that rolls back
  when real or other-set counts change in any supplied table.

### Fixed

- OTLP headers: an empty entry in the list (such as a trailing comma) no longer turns the trace export off.
- `fs::atomic_write` writes a file whose name is close to the 255-byte limit.
- `FixedWindows::within` never returns a negative wait.
- `guard::csrf` accepts a same-origin request that carries no `Host` header (HTTP/2 `:authority`).
- `fs::atomic_write` skips a temp name that is taken instead of failing, and never removes a temp file it did not create.
- `CloudflareAccess::authenticate_async`: requests that arrive during a key-rotation refetch wait for it instead of
  being denied.
- `config::validated_url` refuses an empty host name, a port that is not a number from 0 to 65535, and backslashes.

## [0.9.0] - 2026-12-25

DB: new table `keel_idempotency_key` and sequence `keel_idempotency_token` (feature `idempotency-postgres`).

### Added

- `delivery` (feature `delivery`): `delivery::apply` puts compression (gzip, brotli) and a `Cache-Control: no-store`
  default around an axum router. Routes opt in to more: `revalidate` (`private, no-cache`, an `ETag`, `304`),
  `immutable` (hashed build files), `shell` (`index.html`), and `secret` (never stored, never compressed).
  `VersionTag` (made for one `Caller`, an empty id is refused) answers `304` before the work; any other `ETag` of a
  handler is passed on and never confirmed. Event streams are neither compressed, stored nor buffered. Errors are never stored, requests that
  another site started are never compressed, and no request fails for its `Accept-Encoding`.
- Feature `idempotency`: an `Idempotency-Key` layer for axum (`Idempotency`, `apply`, `Caller`), a `Store` trait with a
  `MemoryStore` bounded in all and per caller, and `assert_twice_is_once` for tests; `docs/idempotency.md` says when to
  use it. The work runs to its end when its caller leaves (`Idempotency::idle` waits for it at shutdown, `run_max`
  and `runs_max` bound it). Work that was stopped or answered 5xx is not run again within
  `MemoryStore::unknown_lifetime` (1 hour), except after 503 or an answer marked `NothingDone`. Each run holds its key by a `Claim`, which a database store can
  commit together with the work. Answers under `delivery::secret` or `do_not_store` are never stored.
  (B-261225-idempotency-keys-for-every-app)
- Feature `idempotency-postgres`: `idempotency::postgres::PostgresStore`, a `Store` that survives a restart and is
  shared by every instance, with its migration (`SCHEMA`, the table `keel_idempotency_key`) for the app's own
  runner. `PostgresStore::done_in` marks the key in the transaction of the work. It adds `sqlx` (no TLS feature:
  the app picks one); an app whose `cargo deny` lists licenses must allow `Zlib` (`foldhash`).
  (B-261225-idempotency-postgres-store)

## [0.8.0] - 2026-12-24

DB: none.

### Added: logo

- A logo (a letter mark in the family colours), favicon and icon files, built from `brand/brand.yaml`.

### Added

- Feature `ids`: `ids::new_id` (`UUIDv7`, increasing within a process) and `ids::parse_id` (the hyphenated form of a
  version 7 UUID only), with `ids::Uuid` re-exported.
- `proxy_identity::CloudflareAccess` (feature `cloudflare-access`): verifies the `Cf-Access-Jwt-Assertion` JWT (RS256,
  `iss`, `aud`, `exp`, `nbf` against the injected `Clock`) with the team's JWKS, cached and refetched (throttled) on an
  unknown `kid` through `authenticate_async`; an empty `sub` is `IdentityKind::Service` (subject = `common_name`);
  `CloudflareAccessConfig` with empty `aud` / team domain = off. (B-261126-keel-proxy-identity-cloudflare)
- `http::read_capped` and `http::BodyError`: a response body is read only up to a given size (opt-in: `.bytes()`,
  `.text()` and `.json()` stay unlimited).
- `http::ClientConfig::same_origin_redirects`, `https_only` and `streaming(connect, idle)` (no total timeout, for
  endless streams; an idle limit ends a silent one).

### Changed

- `http::client` follows no redirect. __Migration__: `error_for_status()` accepts a 3xx, so a caller that relied on
  redirects gets no error but the redirect answer's body; the way out is `ClientConfig::same_origin_redirects()`.
  A redirect to another scheme, host or port is still returned as the 3xx answer.
- `proxy_identity::HttpJwks` refuses a key set over 1 MiB.

### Fixed

- `proxy_identity::VerifiedProxyIdentity::matches` folds ASCII case only: a non-ASCII look-alike (U+212A, the Kelvin
  sign, for `k`) no longer matches. (B-261220-keel-proxy-identity-followups)

## [0.7.0] - 2026-12-22

DB: none.

### Added

- Feature `otlp` (implies `telemetry`): `telemetry::init_with_otlp(default_filter, service_name)` also exports spans
  (level `INFO` and above, never log events) over OTLP/HTTP when `OTEL_EXPORTER_OTLP_ENDPOINT` or
  `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` is set, and returns an `OtlpGuard` that sends the queued spans on drop.
  Without an endpoint it behaves like `init`.

- Licence layout: documentation is CC BY 4.0 (`LICENSES/`, `REUSE.toml`, `reuse lint` in the gate); the name is reserved
  (`TRADEMARKS.md`); contributions need a DCO sign-off (`CONTRIBUTING.md`).

- `proxy_identity` (feature `proxy-identity`): `VerifiedProxyIdentity`, `IdentityKind`, `Verdict`, `Provider` trait,
  `StripIdentityHeadersLayer`, `ProxyIdentityLayer`, and `TailscaleServe` (trusted only from a loopback peer on a
  loopback-only listener); `VerifiedProxyIdentity::matches` does exact whole-address lowercase matching without
  stripping `+tag` or dots. (B-261126-keel-proxy-identity-core)
- `telemetry::request_id_from(x_request_id, traceparent)`: accepts a valid `X-Request-Id`, else the trace-id of a
  valid version-00 W3C `traceparent` header (32 lower-case hex digits, non-zero trace-id and parent-id), else a
  fresh random id. (B-261126-keel-request-id-trace-context)
- `error::ErrorBody::request_id` (`Option<String>`, omitted when `None`) and `ApiError::with_request_id` (ignores
  empty strings). Additive on the wire for existing JSON clients; __Migration__: callers constructing `ErrorBody`
  directly add `request_id: None`. (B-261126-keel-request-id-trace-context)

## [0.6.1] - 2026-12-14

DB: none.

No code change.

### Changed

- The crate can be published to crates.io as `evocaslab-keel` (the import stays `keel`): the release workflow has a
  `publish` job that stays off until the repo variable `PUBLISH_CRATES` is `true`. The package holds the sources, the
  README, the changelog, the security policy and the licenses only.
- `Cargo.lock`: yanked `serde` 1.0.229 and `pin-project-lite` 0.2.17 replaced.

## [0.6.0] - 2026-12-10

DB: none.

### Added

- `window::FixedWindows` (no feature): counts per key in fixed time windows with an injected `Clock`, to bound what
  traffic without a session can write to a database and a log. `hit` counts, `within` refuses a full window with the
  time left.

### Changed

- The package is named `evocaslab-keel` (umbrella prefix, the org's `naming-and-rebrand` practice); the library keeps the
  import name `keel` (`[lib] name`). No code change. __Migration__: add `package = "evocaslab-keel"` to the `keel`
  dependency line with the new tag (`use keel::...` stays) and run `cargo update -p evocaslab-keel`.
- CI: the check job uses the self-hosted runner of the `RUNNER` variable only while the repo is private; a public repo
  always runs on GitHub-hosted runners. A Pages deploy workflow draft for the docs site.

## [0.5.1] - 2026-11-26

DB: none.

### Changed

- Fresh public history: the repo starts again from one commit of this tree under the org identity; the old
  history and tags up to v0.5.0 stay in the private archive repo `keel-history`. __Migration__: move the
  git tag pin to `v0.5.1` (older tags are not in this repo) and run `cargo update -p keel`.
- License: `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`; `license` in `Cargo.toml`), was proprietary. No code
  change. (B-261125-public-ready-gaps-keel)

### Added

- CI: a check workflow (`just q-check` on push to `main` and pull requests) and a release workflow on a `v*` tag; an
  agent skill (`skills/keel/SKILL.md`), a use-cases page (`docs/use-cases.md`) and `just q-bulwark`.
- Brand kit: `brand/brand.yaml` (name, EvoCASLab umbrella colours, no own mark) and the brand book `docs/brand.md`.
  No code change. (B-261126-go-public-round-libs-tools in HQ)

## [0.5.0] - 2026-11-23

DB: none.

### Changed

- The `client` feature builds on `reqwest` 0.13 (feature `rustls`, no default features): the public API
  (`http::client`, `strip_url`) is unchanged, but the returned `reqwest::Client` and `reqwest::Error` are 0.13 types.
  __Migration__: a consumer that names `reqwest` itself moves to 0.13 with the `rustls` feature (0.12's `rustls-tls`
  is gone), or its types will not match keel's. 0.13 verifies certificates with the platform verifier
  instead of the bundled Mozilla roots (`webpki-roots` left the tree). (B-261123-reqwest-0-13)
- Dev tooling lock bump (`typer` 0.29.1, `annotated-doc`, `ty`, `ruff`, `coverage`, `markdown-it-py`); `typer` now pulls in
  `pydantic` (dev tooling only).
- Property tests use `proptest` (dev-dependency only, consumers are unaffected) and shrink a failing input; the
  hand-written xorshift generator is gone (B-261110-proptest-for-properties, R-2611211336-4f47).
- `url` 2.5.8 → 2.5.9 in `Cargo.lock` (RUSTSEC-2026-0592, stack overflow in `Url::origin()` on nested `blob:` URLs); the
  fix is 2 days old, so the lock was bumped past the 7-day cooldown on purpose, after reading the advisory.

## [0.4.0] - 2026-11-16

DB: none.

### Changed

- The `axum` feature no longer pulls in `serde_json` (only the tests used it); the dependency tree of consumers shrinks,
  the API is unchanged. Gate: `cargo shear --deny-warnings`.

- MSRV (`rust-version`) raised from 1.88 to 1.100, the pinned toolchain's minor, as HQ's `rust-pins` check asks for
  private tag-delivered libraries. __Migration__: consumers build with Rust 1.100 or newer (their own pinned toolchain
  already does).

### Added

- `guard`: `CsrfGuard::allow_origins` (extra accepted `Origin`s, full scheme+host+port, case-insensitive) for services
  behind a proxy that rewrites `Host`. Default empty: behaviour unchanged. Additive, no migration.

## [0.3.0] - 2026-11-02

DB: none.

### Added

- `config`: `Secret<T>` (`Debug` and `Display` print `Secret(..)`), `env_or_file` (`NAME` / `NAME_FILE`, both set is an
  error, file trimmed, optional `strict_perms` refuses a group/other-readable key file on unix), `first_set`
  (deprecated-name fallback that returns the name used), `validated_url` / `HttpUrl`, `ConfigError`. All take a lookup
  closure; no hidden environment.
- `fs`: `atomic_write` with `Mode { file, dir, fsync }` and `Mode::private()` (0600/0700): temp file in the
  same folder (`create_new`, mode set at creation), fsync, rename, folder fsync, temp removed on error. A symlink at the
  target is replaced, not followed.
- `http` (feature `client`, pulls in `reqwest` with rustls): `ClientConfig::new(connect, total)` (both timeouts
  required), `client` (returns `Result`, `keel/<version>` user agent, optional `no_proxy`), `strip_url`.
- `guard`: `AllowedHosts` and the `allowed_hosts` middleware (`Host` allow-list; empty allows any; case-insensitive; port
  compared unless `ignore_port`; default 421, `host_not_allowed` error body, status configurable).

__Migration__: none required (additive). Consumers replace local copies:

- One app: `config.rs` `Secret` and `secret()` -> `config::Secret` / `env_or_file`; its `read` fallback closure ->
  `first_set` (warn when the name used is not the first); public-URL check -> `validated_url`; `router.rs` and
  `valhalla.rs` `Client::builder()...unwrap_or_default()` -> `http::client` (the build error is now propagated);
  `auth/http.rs` `check_host` -> `guard::allowed_hosts`.
- Another app: its settings helpers -> `config::Secret`, `first_set`, `validated_url`; its private-file and atomic
  writes -> `fs::atomic_write` (note: a write that keeps an existing file by hard link differs; `atomic_write` replaces
  it, keep that call local if the first-writer-wins behaviour matters); its HTTP clients -> `http::client`; its
  `allowed_hosts` -> `guard::allowed_hosts` (`with_status(BAD_REQUEST)` keeps its 400). A derived `Debug` there
  printed a TOTP key; wrapping it in `config::Secret` fixes the leak.
- A third app: `main.rs` `DatabaseArgs` derives `Debug` over the database URL; wrap the URL in `Secret` (or implement
  `Debug` by hand).

## [0.2.0] - 2026-11-02

DB: none.

### Added

- `guard` (feature `axum`): `CsrfGuard` and the `csrf` middleware (unsafe methods only: `Origin` host must equal
  `Host`, `Sec-Fetch-Site: cross-site|same-site` refused, an optional required header; 403 `csrf_rejected`);
  `SecurityHeaders` and the `security_headers` middleware (`X-Content-Type-Options`, `X-Frame-Options`,
  `Referrer-Policy`, `Content-Security-Policy`, optional HSTS; each set only if absent).

__Migration__: none required (additive). the first app gains the guard (it has SameSite cookies only); HQ and the third app
may replace their own `require_csrf_header` / `csrf_guard` and another app its `security_headers` with these, HQ and
the first app add the security headers.

## [0.1.0] - 2026-11-02

DB: none.

### Added

- `clock`: `Clock`, `SystemClock`, `FixedClock`.
- `shutdown` (feature): `signal` for ctrl-c and SIGTERM, `drain`.
- `telemetry` (feature): `init`, `filter`, `Style`, `request_id`.
- `error` and `health` (feature `axum`): `ApiError`, `ErrorBody`, `liveness`, `readiness`.
- The practices as tests in `tests/practices.rs`.

<!-- Versions before 0.5.1 have no tag in this repository, so they have no link. -->

[Unreleased]: https://github.com/evocaslab/keel/compare/v0.12.0...HEAD
[0.12.0]: https://github.com/evocaslab/keel/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/evocaslab/keel/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/evocaslab/keel/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/evocaslab/keel/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/evocaslab/keel/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/evocaslab/keel/compare/v0.6.1...v0.7.0
[0.6.1]: https://github.com/evocaslab/keel/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/evocaslab/keel/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/evocaslab/keel/releases/tag/v0.5.1
