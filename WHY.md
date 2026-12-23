# Why keel

Rust web services need the same small mechanisms: a clock that tests can set, graceful shutdown, secrets that stay out
of logs, safe file writes, health routes and HTTP clients with timeouts. Copied between projects, they drift apart.
keel holds them once, with tests for what it promises (`tests/practices.rs`).

## Why not something else

- **A web framework**: keel is not one, and brings no database or schema of its own. You keep your framework choice for
  the parts that do not need the `axum` feature.
- **Your own copy**: each copy has to be fixed and tested separately.
- **Several small crates**: keel is one crate, and feature flags turn on only what a service needs.

## When not to use it

- You need domain logic, a data model or a service that runs on its own: keel holds mechanisms only
  ([use cases](docs/use-cases.md)).
- You need an API that will not change: the version is `0.x`, so a minor release may break it.
