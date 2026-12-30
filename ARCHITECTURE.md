# Architecture

Reviewed against the code on 2026-12-30.

keel is a Rust library (a crate, delivered as a git tag and, once the release workflow's publish job is switched on,
as `evocaslab-keel` on crates.io) with the basics every evocaslab web
service needs: a testable clock, config loading, atomic file writes, graceful shutdown, tracing setup, the JSON error
body, health responses, CSRF and security-header guards, compression and cache headers for axum, an HTTP
client with required timeouts, fixed-window counters, sortable ids, demo sets, idempotency keys and a blob store port for uploaded files. It has no
process of its own: a service links it, and the "Words inside the library and in callers" table in the README says what
keel never knows (domain words).

Colours repeat what the shapes already say (person: stadium, service: box, store: cylinder, trigger: hexagon, external:
dashed outline), see the palette in the org's `architecture-diagrams` practice.

## Context

```mermaid
flowchart LR
    accTitle: Context
    accDescr: A browser user and the process manager reach a service that links keel. The service calls other HTTP services, writes log lines to a tracing sink, sends spans to an OpenTelemetry collector, writes files and stores blobs in an S3-compatible object store.
    user(["Service user [person]"]) -->|"requests [HTTP]"| app["Service process with keel [Rust]"]
    pm{{"Process manager [systemd, Docker]"}} -->|"SIGTERM, ctrl-c [signal]"| app
    app -->|"calls [HTTPS, client feature]"| up["Upstream HTTP services [external]"]
    app -->|"log lines [stderr, journald]"| sink["Log sink [external]"]
    app -->|"atomic writes [files]"| disk[("Files on disk")]
    app -->|"spans [OTLP/HTTP, otlp feature]"| otel["Trace collector [external]"]
    app -->|"blobs [S3 API, blob-s3 feature]"| s3[("S3-compatible store [external]")]
    classDef person fill:#F2E6ED,stroke:#A8558A,stroke-width:2px,color:#1B1F24
    classDef service fill:#D9EAF3,stroke:#0072B2,stroke-width:2px,color:#1B1F24
    classDef store fill:#E0ECE0,stroke:#2E7D32,stroke-width:2px,color:#1B1F24
    classDef trigger fill:#F1E7D9,stroke:#A35F00,stroke-width:2px,color:#1B1F24
    classDef external fill:#E9E9E9,stroke:#6E6E6E,stroke-width:2px,color:#1B1F24,stroke-dasharray:5 3
    class user person
    class app service
    class pm trigger
    class up,sink,otel external
    class disk,s3 store
```

## Containers

A library has no runnable unit; the only container is the service process that links it. The diagram shows keel's
parts inside it, with the cargo feature each needs (`Cargo.toml`, `[features]`).

```mermaid
flowchart TB
    accTitle: Containers
    accDescr: Inside the service process, the service code calls keel modules. Always-on modules are clock, config, fs and window. Feature-gated modules are ids, shutdown, telemetry, the axum group of error, health and guard, delivery, the http client, proxy_identity, demo_data, idempotency with its in-memory and PostgreSQL stores, overload, catch_panic and the baseline test helper.
    subgraph proc["Service process"]
        code["Service code [Rust, owns the domain]"]
        subgraph core["keel always on"]
            clock["clock [Clock trait]"]
            config["config [Secret, loaders]"]
            fsmod["fs [atomic_write]"]
            winmod["window [FixedWindows]"]
        end
        subgraph gated["keel behind features"]
            idsmod["ids [feature ids]"]
            idem["idempotency [layer, MemoryStore, PostgresStore]"]
            demo["demo_data [feature demo-data]"]
            overloadmod["overload [feature overload]"]
            panicmod["catch_panic [feature catch-panic]"]
            baselinemod["baseline [feature baseline-test, tests only]"]
            shutdown["shutdown [feature shutdown]"]
            telemetry["telemetry [features telemetry, otlp]"]
            axumgrp["error, health, guard [feature axum]"]
            deliverymod["delivery [feature delivery]"]
            httpc["http [feature client]"]
            proxyid["proxy_identity [feature proxy-identity]"]
            blobmod["blob [features blob, blob-s3, testkit]"]
        end
        code --> core
        code --> gated
    end
    pm{{"Process manager [signals]"}} -->|"SIGTERM"| shutdown
    axumgrp -->|"JSON error body"| user(["Service user [person]"])
    httpc -->|"HTTPS"| up["Upstream HTTP services [external]"]
    telemetry -->|"log lines"| sink["Log sink [external]"]
    telemetry -->|"spans [OTLP/HTTP]"| otel["Trace collector [external]"]
    fsmod -->|"rename"| disk[("Files on disk")]
    blobmod -->|"blobs [S3 API]"| s3[("S3-compatible store [external]")]
    idem -->|"keys and answers [SQL, idempotency-postgres]"| pg[("PostgreSQL of the service")]
    demo -->|"count and remove named sets [SQL]"| pg
    classDef person fill:#F2E6ED,stroke:#A8558A,stroke-width:2px,color:#1B1F24
    classDef service fill:#D9EAF3,stroke:#0072B2,stroke-width:2px,color:#1B1F24
    classDef store fill:#E0ECE0,stroke:#2E7D32,stroke-width:2px,color:#1B1F24
    classDef trigger fill:#F1E7D9,stroke:#A35F00,stroke-width:2px,color:#1B1F24
    classDef external fill:#E9E9E9,stroke:#6E6E6E,stroke-width:2px,color:#1B1F24,stroke-dasharray:5 3
    class code,clock,config,fsmod,winmod,idsmod,idem,demo,shutdown,telemetry,axumgrp,deliverymod,httpc,proxyid,overloadmod,panicmod,baselinemod,blobmod service
    class pm trigger
    class user person
    class up,sink,otel external
    class disk,pg,s3 store
```

Features and what they pull in: `idempotency` implies `axum` and pulls `sha2`, `tokio` and `tower`; `idempotency-postgres` implies `idempotency`
and pulls `sqlx`; `ids` pulls `uuid`; `shutdown` pulls `tokio`; `telemetry` pulls `tracing`, `tracing-subscriber`,
`getrandom`; `otlp` implies `telemetry` and pulls the `opentelemetry` crates and `reqwest` (rustls, blocking); `axum`
pulls `axum`, `serde`, `tracing`; `delivery` pulls `axum`, `tower-http` (gzip, brotli), `sha2`, `tracing`; `client` pulls `reqwest` (rustls); `proxy-identity` pulls `axum`, `tower`,
`tracing`; `cloudflare-access` pulls `proxy-identity`, `client`, `jsonwebtoken` (aws-lc-rs backend, already built for
rustls), `serde`, `serde_json`; `blob` pulls `async-trait`, `bytes`, `futures-core`, `futures-util`, `sha2`;
`blob-s3` implies `blob` and pulls `object_store` (`aws`); `testkit` implies `blob` and pulls nothing. The one outbound
call of `cloudflare-access` is the team's JWKS URL
(`https://<team domain>/cdn-cgi/access/certs`), cached, refetched on an unknown `kid`. No feature is on by default.
`overload` implies `axum` and pulls `http-body` and `tokio`. `catch-panic` implies `axum` and pulls `tower-http`
(`catch-panic`); `baseline-test` implies `axum` and pulls `serde_json`, `tokio` (with `test-util`) and `tower`.
Always available: `time` only.

## Codemap

One line per module (`src/lib.rs` declares them): what it owns and what it must not know about.

- `src/clock.rs` (always): `Clock`, `SystemClock`, `FixedClock`. Knows only `time`; code takes `&dyn Clock`, never
  the system time.
- `src/config.rs` (always): `Secret`, `env_or_file`, `first_set`, `validated_url`. Takes a lookup closure, so it
  never reads the environment or the clock, and has no I/O dependency but reading a secret file.
- `src/fs.rs` (always): `atomic_write` and `Mode` (temp file, sync, rename). Knows `std` only.
- `src/window.rs` (always): `FixedWindows`, counts per key in fixed time windows, in memory. Takes a `Clock`; does not
  know what a key stands for.
- `src/blob.rs` and `src/blob/` (`blob`): `BlobStore`, `BlobKey`, `BlobDigest`, ranges and streams, `MemoryStore`,
  `sweep_staging` (takes a `Clock`), `S3Store` (`blob-s3`), `testkit::contract` (`testkit`). Knows no owner, file
  name, content type or quota. `backup` (manifest export and import, blocking file I/O) and `media` (magic bytes,
  image metadata strip; pure, caps passed in).
- `src/demo_data.rs` (`demo-data`, pulls `sha2` and `sqlx`) derives stable ids and checks removal in one
  transaction on the application's connection. The application owns the tables, origin columns and seed data.
- `src/idempotency.rs` (`idempotency`): the `apply` middleware, `Caller`, `Claim`, the `Store` trait, `MemoryStore`,
  `DoNotStore` (which `delivery::secret` sets too), `NothingDone` and `assert_twice_is_once`. Runs the work in its own `tokio` task.
  Builds on `error::ApiError` and `clock`; knows no route, user, table or transaction type.
- `src/idempotency/postgres.rs` (`idempotency-postgres`): `PostgresStore`, `SCHEMA` (`migrations/postgres/`),
  `done_in`, `purge`. Owns the table `keel_idempotency_key`; the app applies the migration and passes the pool.
- `src/overload.rs` (`overload`): `Overload` and `apply`, the in-flight limit and request timeout; holds the places and
  the refusal count in memory. Builds on `error::ApiError`; knows no route but the exempt paths the caller names.
- `src/catch_panic.rs` (`catch-panic`): `apply`, tower-http's `CatchPanicLayer` answering through `error::ApiError`.
- `src/baseline.rs` (`baseline-test`): `Baseline`, `Violation`, `Rule`: probe routes inside a service's own layer stack,
  run on tokio's paused clock. Knows the error body and `x-request-id`, not which layers hold a rule.
- `src/ids.rs` (`ids`): `new_id`, `parse_id`, `IdError`. `UUIDv7` only; knows no entity or table.
- `src/shutdown.rs` (`shutdown`): `signal()` (ctrl-c, SIGTERM) and `drain()`. Knows `tokio`; not the server.
- `src/telemetry.rs` (`telemetry`): `init`, `filter`, `Style`, request ids, and with `otlp` `init_with_otlp` and
  `OtlpGuard` (a batch thread that posts spans, never events). The only module that reads the environment
  (`RUST_LOG`, `JOURNAL_STREAM`, `OTEL_EXPORTER_OTLP_*`); the pure helpers take the values as arguments.
- `src/error.rs` (`axum`): `ApiError`, `ErrorBody`, `INTERNAL_DETAIL`. Never puts a 500's cause in the body.
- `src/health.rs` (`axum`): `liveness`, `readiness`, `Check`. Liveness touches no dependency; readiness reports a
  check's name and result, never its failure text.
- `src/guard.rs` (`axum`): `CsrfGuard`, `SecurityHeaders`, `AllowedHosts` and their middleware. Builds on
  `error::ApiError`; knows no route or domain.
- `src/delivery.rs` (`delivery`): `apply` (compression, the `no-store` default), the marks `revalidate`, `immutable`,
  `shell` and `secret`, `VersionTag`, `Caller`. Compression is tower-http's; serving files stays with the service. Knows no
  route, session or user: `Caller` holds an id it only hashes.
- `src/http.rs` (`client`): `ClientConfig`, `client`, `read_capped`, `BodyError`, `strip_url`. Timeouts are required (`streaming`: an idle limit, no total one), redirects refused unless same origin; knows `reqwest` only.
- `src/proxy_identity.rs` (`proxy-identity`): `VerifiedProxyIdentity`, `Verdict`, `Provider`, `StripIdentityHeadersLayer`, `ProxyIdentityLayer`, `TailscaleServe`, and with `cloudflare-access` (`src/proxy_identity/cloudflare.rs`) `CloudflareAccess`, `CloudflareAccessConfig`. Strips spoofable proxy identity headers and verifies proxy-terminated identity; knows no session, user table or route policy.

## Flows

None drawn. A request through the guards is a chain of axum layers (`allowed_hosts`, `security_headers`, `csrf`,
then the handler); failures answer through `ApiError`. The order is the service's choice, shown in the `guard.rs`
module doc. The modules form no separate contexts, so there is no context map.

`delivery::apply` wraps the finished router: the request passes `defaults`, compression, then the route's mark and the
handler; the answer goes back the same way, so `defaults` sees the final headers.

## State machines

One: an idempotency key in a `Store` (`src/idempotency.rs`). Otherwise `FixedClock` holds one instant behind a
`Mutex`, `FixedWindows` a map of counts and `Overload` a count of taken places: values, not state machines.
The areas of `blob` are key prefixes. The service moves blobs between them.

```mermaid
stateDiagram-v2
    accTitle: Idempotency key
    accDescr: A free key is taken by the first request. It runs until it answers, fails or is stopped, which keeps the key, or says that nothing was done, which frees it. A kept key is forgotten after its lifetime; an answered one also earlier, to make room. A key with an unknown outcome has its own, shorter lifetime and is never forgotten early.
    [*] --> Running: first request
    Running --> Stored: answered
    Running --> NotStored: secret, cookie, stream or too large
    Running --> Unknown: panic, 408, 5xx but 503, run_max
    Running --> [*]: 503, 425, 429, NothingDone
    Stored --> [*]: lifetime over, room needed
    NotStored --> [*]: lifetime over, room needed
    Unknown --> [*]: unknown_lifetime over
```

## Invariants

Each is enforced by `tests/architecture.rs` unless noted.

- The environment is read in one place: one private function of `telemetry`, used by `init` and `init_with_otlp`
  (the OpenTelemetry crates read their own `OTEL_*` variables besides). No other file in `src/` calls `std::env::var`
  or `env::vars`, and `config` takes a lookup closure instead. (Test:
  `the_environment_is_read_only_in_telemetry_init`.)
- `clock`, `config`, `fs` and `window` use no optional dependency (`axum`, `tokio`, `tracing`, `reqwest`, `serde`), so they work
  with no feature on. (Test: `always_on_modules_use_no_optional_dependency`.)
- Every module behind a feature is declared with `#[cfg(feature = ...)]` in `src/lib.rs`, and `default = []`. (Test:
  `features_gate_the_optional_modules`.)
- A 500 never leaks its cause, and a `Secret` never prints: pinned by `tests/practices.rs` and the unit tests in
  `src/config.rs`.
- With `delivery::apply`, an answer nobody marked is `no-store`, and only a found, non-HTML file is `immutable`; a `304`
  comes only from a hash of the body or a `VersionTag`, and a mark never loosens a handler's own policy. (Tests:
  `tests/delivery.rs`.)
- The guards are strict by default but not applied by default: `CsrfGuard::new()` checks Origin and `Sec-Fetch-Site`,
  and `SecurityHeaders::new()` sets nosniff, DENY framing, `no-referrer` and `DEFAULT_CSP` with HSTS off; a service
  still adds `guard::csrf` and `guard::security_headers` as layers, and keel cannot enforce that (the README example
  shows how). (Test: `guard_defaults_are_strict`, plus the behaviour tests in `tests/practices.rs`.)
