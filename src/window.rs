//! Counts in fixed windows, to bound what traffic without a session can make a service write to its database and log.
//!
//! A window starts with the first call for its key and ends one length later, whatever came in between. Counts live in
//! memory, per process: they start again after a restart.
//!
//! ```
//! use std::sync::Arc;
//!
//! use keel::clock::SystemClock;
//! use keel::window::FixedWindows;
//!
//! let rejected = FixedWindows::new(time::Duration::minutes(1), Arc::new(SystemClock));
//! // Write the first 10 rejected requests of a window, and say once that the rest are dropped.
//! match rejected.hit("bad-input") {
//!     ..=10 => { /* record it */ }
//!     11 => { /* log that no more are recorded in this window */ }
//!     _ => {}
//! }
//! ```
//!
//! This is not a client throttle: a window can let through twice its limit around its end.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};

use time::{Duration, OffsetDateTime};

use crate::clock::Clock;

/// How many times something happened per key in the key's current window.
///
/// Keys of ended windows are dropped, at most once per window length. Nothing limits how many keys one window holds,
/// so take keys from a bounded set (a tenant, a record id, `()` for one global count), never from text a client
/// chooses freely.
pub struct FixedWindows<K> {
    length: Duration,
    clock: Arc<dyn Clock>,
    state: Mutex<State<K>>,
}

struct State<K> {
    windows: HashMap<K, Window>,
    last_sweep: Option<OffsetDateTime>,
}

struct Window {
    start: OffsetDateTime,
    count: usize,
}

/// Without the keys: they may name a person or an address.
impl<K> fmt::Debug for FixedWindows<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FixedWindows")
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

impl<K: Eq + Hash> FixedWindows<K> {
    /// Windows of `length` each, timed by `clock`. A zero or negative `length` ends a window at once.
    #[must_use]
    pub fn new(length: Duration, clock: Arc<dyn Clock>) -> Self {
        Self {
            length,
            clock,
            state: Mutex::new(State {
                windows: HashMap::new(),
                last_sweep: None,
            }),
        }
    }

    /// Count one more for `key`; returns the number in its window, this one included.
    pub fn hit(&self, key: K) -> usize {
        self.with_window(key, |window, _| {
            window.count = window.count.saturating_add(1);
            window.count
        })
    }

    /// Count one more for `key` unless its window already holds `limit`. A refused call is not counted.
    ///
    /// # Errors
    /// The time until the key's window ends, for a `Retry-After`.
    pub fn within(&self, key: K, limit: usize) -> Result<(), Duration> {
        self.with_window(key, |window, now| {
            if window.count >= limit {
                // never below zero, also with a negative `length`
                return Err(self
                    .length
                    .saturating_sub(now - window.start)
                    .max(Duration::ZERO));
            }
            window.count = window.count.saturating_add(1);
            Ok(())
        })
    }

    /// Run `act` on the current window of `key`, under the lock.
    fn with_window<T>(&self, key: K, act: impl FnOnce(&mut Window, OffsetDateTime) -> T) -> T {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // Read under the lock, so calls see time in the order they are counted.
        let now = self.clock.now();
        let length = self.length;
        // An ended window and a missing one answer alike, so sweeping only frees memory.
        if state.last_sweep.is_none_or(|at| now - at >= length) {
            state.windows.retain(|_, w| now - w.start < length);
            state.last_sweep = Some(now);
        }
        let window = state.windows.entry(key).or_insert(Window {
            start: now,
            count: 0,
        });
        if now - window.start >= length {
            *window = Window {
                start: now,
                count: 0,
            };
        }
        act(window, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;

    #[test]
    fn the_wait_of_a_refusal_is_never_negative() {
        let clock = FixedClock::new(OffsetDateTime::UNIX_EPOCH);
        let windows = FixedWindows::new(Duration::seconds(-5), Arc::new(clock));
        assert_eq!(windows.within("a", 0), Err(Duration::ZERO));
    }

    #[test]
    fn keys_of_ended_windows_are_dropped() {
        let clock = FixedClock::new(OffsetDateTime::UNIX_EPOCH);
        let windows = FixedWindows::new(Duration::minutes(1), Arc::new(clock.clone()));
        let tracked = || windows.state.lock().unwrap().windows.len();
        for key in 0..5 {
            windows.hit(key);
        }
        clock.advance(Duration::seconds(30));
        windows.hit(5);
        assert_eq!(tracked(), 6, "no window has ended");
        clock.advance(Duration::seconds(30));
        windows.hit(6);
        assert_eq!(tracked(), 2, "only the running windows stay");
    }
}
