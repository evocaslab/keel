//! Sortable ids: `UUIDv7`, one generator and one parser.
//!
//! A `UUIDv7` starts with its creation time in milliseconds, so new keys land at the end of a database index. It also
//! means an id **dates itself** and is not a secret: use a random token for a share link, an invite, a password reset
//! or a session, and check access on every read whatever the id looks like.
//!
//! ```
//! use keel::ids::{new_id, parse_id};
//!
//! let first = new_id();
//! let second = new_id();
//! assert!(first < second);
//! assert_eq!(parse_id(&first.to_string()), Ok(first));
//! ```
//!
//! Order holds within one process. Across processes and hosts it is only as good as their clocks, so order by a stored
//! creation time where the order matters.

use std::fmt;

/// The id type, re-exported so that a caller and keel name the same one.
pub use uuid::Uuid;

/// Length of the hyphenated form, `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`.
const HYPHENATED_LEN: usize = 36;

/// Why a text is not an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdError {
    /// Not the hyphenated 36-character form.
    Malformed,
    /// A UUID, but not version 7 of the RFC 9562 variant.
    NotVersion7,
}

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "not a hyphenated UUID",
            Self::NotVersion7 => "not a version 7 UUID",
        })
    }
}

impl std::error::Error for IdError {}

/// A new `UUIDv7`, greater than every id this process made before.
///
/// Reads the system time. No [`Clock`](crate::clock::Clock) is injected: the time inside an id is only a sort key, and
/// a creation time that logic reads is stored on its own, from the clock.
#[must_use]
pub fn new_id() -> Uuid {
    Uuid::now_v7()
}

/// Reads a `UUIDv7` written in the hyphenated form, in either letter case.
///
/// The braced, `urn:uuid:` and 32-digit forms are refused, so that one id has one shape.
///
/// # Errors
///
/// [`IdError::Malformed`] for any other text, [`IdError::NotVersion7`] for another kind of UUID (nil and max
/// included).
pub fn parse_id(text: &str) -> Result<Uuid, IdError> {
    if text.len() != HYPHENATED_LEN {
        return Err(IdError::Malformed);
    }
    let id = Uuid::try_parse(text).map_err(|_| IdError::Malformed)?;
    if id.get_version_num() != 7 || id.get_variant() != uuid::Variant::RFC4122 {
        return Err(IdError::NotVersion7);
    }
    Ok(id)
}
