# claude/b-261230-baseline-check

## Added

- `catch_panic` (feature `catch-panic`): `apply` answers a panicking handler with 500 in the error body.
- `baseline` (feature `baseline-test`): a test helper that checks a service's layer stack by behaviour (panic, body
  limit, timeout, request id). HQ item `B-261230-web-service-baseline-checked`, criterion 1 (keel part).

## Tests

`tests/baseline.rs`: a complete stack passes; each missing layer is named; a stated limit or timeout that the stack
does not hold fails.
