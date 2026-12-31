# feat/overload-layer

## Added

- `overload` (feature `overload`): an in-flight limit and request timeout layer for axum that refuses at once with 503
  and `Retry-After`. See [docs/overload.md](../overload.md). HQ item `B-261229-keel-overload-layer`.

## Tests

`tests/overload.rs` (refusal with the health route still answering, an open stream, a timeout, a caller that leaves);
`just q-check`.
