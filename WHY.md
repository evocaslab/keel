# Why keel

Rust web services need the same small mechanisms: a clock that tests can set, graceful shutdown, secrets that stay out
of logs, safe file writes, health routes and HTTP clients with timeouts. Copied between projects, they drift apart.
keel holds them once, with tests for what it promises (`tests/practices.rs`).

## Why not something else

- **A web framework**: keel is not one, and brings no database or schema by default; only the opt-in
  `idempotency-postgres` feature brings a table of its own. You keep your framework choice for the parts that do not
  need the `axum` feature.
- **Your own copy**: each copy has to be fixed and tested separately.
- **Several small crates**: keel is one crate, and feature flags turn on only what a service needs.

## Compared with

Checked on 2026-12-31.

| Alternative | Best at | Pick it instead when |
| --- | --- | --- |
| [tower-http](https://github.com/tower-rs/tower-http) | Many HTTP middlewares (tracing, compression, redirects) for any `tower` stack | Middleware is all you lack |
| [foundations](https://github.com/cloudflare/foundations) | Logging, tracing, metrics, settings, memory profiling and `seccomp` for production services | You need metrics, profiling or syscall sandboxing |
| [Loco](https://github.com/loco-rs/loco) | A Rails-like framework with ORM, background jobs and mailers | You want conventions and generators for a whole app |
| [Roadster](https://github.com/roadster-rs/roadster) | An `axum` framework with database, workers, email and OpenAPI support | You want one framework to wire all of that |
| [summer-rs](https://github.com/summer-rs/summer-rs) | A plug-in framework inspired by Spring Boot, configured in TOML | You like attribute macros and auto-configuration |

## When not to use it

- You need domain logic, a data model or a service that runs on its own: keel holds mechanisms only
  ([use cases](docs/use-cases.md)).
- You need an API that will not change: the version is `0.x`, so a minor release may break it.

## Sources

Opened on 2026-12-31: the READMEs of [tower-http](https://github.com/tower-rs/tower-http),
[foundations](https://github.com/cloudflare/foundations), [Loco](https://github.com/loco-rs/loco),
[Roadster](https://github.com/roadster-rs/roadster) and [summer-rs](https://github.com/summer-rs/summer-rs), and the
[feature list of foundations](https://docs.rs/foundations/). Only these were compared; other crates exist.
