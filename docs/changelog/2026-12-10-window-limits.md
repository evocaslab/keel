# feat/window-limits

## Added

- `window::FixedWindows`: fixed-window counters per key with an injected clock (no feature, no new dependency).
  Ended windows are dropped at most once per window length; `Debug` shows no keys.
- Kept apart from a per-client throttle on purpose: this one allows up to twice its limit around a window's end and
  does not count refused calls.

## Tests

`tests/practices.rs` (`window_practices`), a model-based property test in `tests/properties.rs`, a unit test of the
sweep in `src/window.rs`; `just q-check`.
