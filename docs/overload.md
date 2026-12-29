# Overload protection (`keel::overload`, feature `overload`)

A service that takes every request makes all of them slow. This layer keeps a maximum of requests in progress and
refuses the rest at once, so the caller can retry and the accepted work still finishes.

```rust
use std::num::NonZeroUsize;
use std::time::Duration;

use keel::overload::{self, Overload};

let limit = Overload::new(NonZeroUsize::new(64).ok_or("zero")?, Duration::from_secs(10))
    .exempt("/health/live")
    .exempt("/health/ready");
let app = overload::apply(routes, &limit);
```

## What it does

- Over the limit: 503 `overloaded` with `Retry-After` (default 1 s), in keel's error body. Nothing waits.
- A handler that has not answered within the timeout is dropped: 503 `request_timeout`, same header.
- `answer_with(fn(Refusal) -> Response)` answers in the service's own error format instead (another status or
  code); the layer still sets `Retry-After`.
- Exempt paths are never refused nor timed out. Use it for liveness and readiness: a busy service that fails its
  health check gets restarted, which makes the overload worse.
- `limit.refused()` counts refusals since the start (export it as a metric). At most one warning a minute is logged.

## Streams

A response keeps its place until its body ends or is dropped, so an open SSE or other streamed answer counts against
the limit for as long as it is open (`tests/overload.rs`). The timeout covers only the time until the answer starts;
it never cuts a stream. Give long-lived streams their own router and limit, then merge, so they cannot take every
place from short requests:

```rust
let api = overload::apply(api_routes, &api_limit);
let events = overload::apply(event_routes, &events_limit);
let app = api.merge(events);
```

## Choosing the numbers

- The limit is the service's own: take it from a load measurement, not from a guess.
- The database pool wait must be shorter than the request timeout, so a full pool fails as a database error and not as
  a silent timeout.

## Limits

- A timed out handler is cancelled at its next await: a write it had started may or may not have happened. Use
  [`idempotency`](idempotency.md) for unsafe requests (it runs the work to its end when its caller leaves).
- One limit for one process; it is not a per-client rate limit, and replicas do not share it.
- Put it on the outermost router: an exempt path is compared with the path that router sees.
