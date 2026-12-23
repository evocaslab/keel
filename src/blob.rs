//! A blob store port: where uploaded files live, behind one trait.
//!
//! - [`BlobStore`]: put, copy, ranged get, head, delete, list, exists. Bodies are streams, so a large file is never
//!   held whole by the caller.
//! - [`BlobKey`]: a validated key in one of three [`Area`]s: `staging` (still arriving), `quarantine` (waiting for
//!   checks), `published` (safe to serve). Published content is addressed by its [`BlobDigest`]
//!   ([`BlobKey::published`]).
//! - [`MemoryStore`] for tests and development; `S3Store` with feature `blob-s3`.
//! - [`sweep_staging`] removes uploads that never finished.
//! - `testkit::contract` (feature `testkit`) is the behaviour every implementation must pass.
//! - [`backup`]: export to a folder with a manifest of digests, import it back, check that every row is covered.
//! - [`media`]: the type of an upload from its first bytes, and images without their metadata.
//!
//! The store knows no owner, file name, content type or quota: those belong to the caller's database row. Cap the
//! size of an upload with [`capped`] before [`BlobStore::put`].
//!
//! ```
//! use keel::blob::{Area, BlobKey, BlobStore, MemoryStore, bytes_stream, capped};
//!
//! # tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
//! let store = MemoryStore::new();
//! let staging = BlobKey::new(Area::Staging, "upload-1")?;
//! let stored = store.put(&staging, capped(bytes_stream(&b"hello"[..]), 1024)).await?;
//! // ... check the content, then publish it under its digest:
//! let published = BlobKey::published(&stored.digest);
//! store.copy(&staging, &published).await?;
//! store.delete(&staging).await?;
//! assert_eq!(store.head(&published).await?.size, 5);
//! # Ok::<(), keel::blob::BlobError>(())
//! # })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::fmt;
use std::ops::Range;
use std::pin::Pin;
use std::str::FromStr;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures_core::Stream;
use futures_util::{StreamExt, stream};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

pub mod backup;
pub mod media;
mod memory;
#[cfg(feature = "blob-s3")]
mod s3;
mod sweep;
#[cfg(feature = "testkit")]
pub mod testkit;

pub use memory::MemoryStore;
#[cfg(feature = "blob-s3")]
pub use s3::{S3Config, S3Store};
pub use sweep::sweep_staging;

/// The longest key [`BlobKey`] accepts, in bytes.
pub const KEY_MAX: usize = 512;

/// Why a blob operation failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum BlobError {
    /// No blob under this key.
    NotFound(BlobKey),
    /// The text is not a valid key; the reason is safe to show.
    InvalidKey(&'static str),
    /// The text is not a sha256 digest (64 lower-case hex digits).
    InvalidDigest,
    /// The range selects no byte of a blob of `size` bytes (HTTP 416).
    RangeNotSatisfiable {
        /// The size of the blob.
        size: u64,
    },
    /// The body is longer than the cap given to [`capped`] or [`collect`] (HTTP 413).
    TooLarge {
        /// The cap in bytes.
        max: u64,
    },
    /// A backup's copy of this blob is not what its manifest says.
    Corrupt(BlobKey),
    /// The text is not a backup manifest; the reason is safe to show.
    InvalidManifest(&'static str),
    /// The store, or the source of a body, failed.
    Backend(Box<dyn std::error::Error + Send + Sync>),
}

impl fmt::Display for BlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(key) => write!(f, "no blob at {key}"),
            Self::InvalidKey(reason) => write!(f, "invalid blob key: {reason}"),
            Self::InvalidDigest => f.write_str("not a sha256 digest"),
            Self::RangeNotSatisfiable { size } => {
                write!(f, "range not satisfiable for a blob of {size} bytes")
            }
            Self::TooLarge { max } => write!(f, "larger than {max} bytes"),
            Self::Corrupt(key) => write!(f, "the backup of {key} is damaged"),
            Self::InvalidManifest(reason) => write!(f, "invalid manifest: {reason}"),
            Self::Backend(cause) => write!(f, "blob store: {cause}"),
        }
    }
}

impl std::error::Error for BlobError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Backend(cause) => Some(&**cause),
            _ => None,
        }
    }
}

/// The sha256 of a blob's bytes. `Display` and `FromStr` use 64 lower-case hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlobDigest([u8; 32]);

impl BlobDigest {
    /// The digest of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self::from_hasher(Sha256::new_with_prefix(bytes))
    }

    fn from_hasher(hasher: Sha256) -> Self {
        let mut digest = [0; 32];
        digest.copy_from_slice(&hasher.finalize());
        Self(digest)
    }

    /// The raw 32 bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for BlobDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for BlobDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BlobDigest({self})")
    }
}

impl FromStr for BlobDigest {
    type Err = BlobError;

    fn from_str(text: &str) -> Result<Self, BlobError> {
        fn nibble(c: u8) -> Result<u8, BlobError> {
            match c {
                b'0'..=b'9' => Ok(c - b'0'),
                b'a'..=b'f' => Ok(c - b'a' + 10),
                _ => Err(BlobError::InvalidDigest),
            }
        }
        if text.len() != 64 {
            return Err(BlobError::InvalidDigest);
        }
        let mut digest = [0; 32];
        for (byte, [high, low]) in digest.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
            *byte = (nibble(*high)? << 4) | nibble(*low)?;
        }
        Ok(Self(digest))
    }
}

/// The part of the store a key lives in. A blob is served only from [`Area::Published`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Area {
    /// Uploads still arriving; [`sweep_staging`] removes old ones.
    Staging,
    /// Complete uploads waiting for checks.
    Quarantine,
    /// Checked content.
    Published,
}

impl Area {
    /// Every area.
    pub const ALL: [Self; 3] = [Self::Staging, Self::Quarantine, Self::Published];

    /// The first segment of the keys in this area.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Staging => "staging",
            Self::Quarantine => "quarantine",
            Self::Published => "published",
        }
    }
}

/// A validated blob key: `<area>/<segment>[/<segment>...]`.
///
/// A segment holds `A-Z a-z 0-9 . _ -` and is neither `.` nor `..`, so a key can never leave its area, also not
/// when a store maps it to a file path. Never build one from a name a user chose: use an id or the digest.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlobKey(String);

impl BlobKey {
    /// The key `name` in `area`; `name` may hold several segments.
    ///
    /// # Errors
    ///
    /// [`BlobError::InvalidKey`] when a segment is empty, `.`, `..` or holds another character, or the whole key is
    /// longer than [`KEY_MAX`].
    pub fn new(area: Area, name: &str) -> Result<Self, BlobError> {
        let key = format!("{}/{name}", area.as_str());
        if key.len() > KEY_MAX {
            return Err(BlobError::InvalidKey("too long"));
        }
        for segment in name.split('/') {
            if matches!(segment, "" | "." | "..") {
                return Err(BlobError::InvalidKey("empty, `.` or `..` segment"));
            }
            if !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            {
                return Err(BlobError::InvalidKey("character outside A-Z a-z 0-9 . _ -"));
            }
        }
        Ok(Self(key))
    }

    /// Where published content with this digest lives: `published/ab/cd/<digest>`.
    #[must_use]
    pub fn published(digest: &BlobDigest) -> Self {
        let hex = digest.to_string();
        Self(format!(
            "{}/{}/{}/{hex}",
            Area::Published.as_str(),
            &hex[..2],
            &hex[2..4]
        ))
    }

    /// The area the key belongs to.
    #[must_use]
    pub fn area(&self) -> Area {
        if self.0.starts_with("staging/") {
            Area::Staging
        } else if self.0.starts_with("quarantine/") {
            Area::Quarantine
        } else {
            Area::Published
        }
    }

    /// The whole key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BlobKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for BlobKey {
    type Err = BlobError;

    fn from_str(text: &str) -> Result<Self, BlobError> {
        let (area, name) = text
            .split_once('/')
            .ok_or(BlobError::InvalidKey("no area"))?;
        let area = Area::ALL
            .into_iter()
            .find(|a| a.as_str() == area)
            .ok_or(BlobError::InvalidKey("unknown area"))?;
        Self::new(area, name)
    }
}

/// One byte range of a request, as HTTP `Range` states it (RFC 9110).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// `bytes=<first>-`: from an offset to the end.
    From(u64),
    /// `bytes=<first>-<last>`: both ends included.
    Inclusive {
        /// The first byte.
        first: u64,
        /// The last byte; past the end means the end.
        last: u64,
    },
    /// `bytes=-<n>`: the last `n` bytes.
    Suffix(u64),
}

/// The half-open byte positions `range` selects in a blob of `size` bytes; `None` selects everything.
///
/// # Errors
///
/// [`BlobError::RangeNotSatisfiable`] when the range selects no byte: it starts at or past the end, ends before it
/// starts, or is a suffix of zero bytes.
pub fn resolve_range(range: Option<ByteRange>, size: u64) -> Result<Range<u64>, BlobError> {
    let selected = match range {
        None => return Ok(0..size),
        Some(ByteRange::From(first)) => first..size,
        Some(ByteRange::Inclusive { first, last }) => first..last.saturating_add(1).min(size),
        Some(ByteRange::Suffix(n)) => size.saturating_sub(n)..size,
    };
    if selected.start < selected.end {
        Ok(selected)
    } else {
        Err(BlobError::RangeNotSatisfiable { size })
    }
}

/// A body: chunks of bytes, or the error that ended them.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, BlobError>> + Send>>;

/// A body of bytes already in memory.
pub fn bytes_stream(bytes: impl Into<Bytes>) -> ByteStream {
    Box::pin(stream::iter([Ok(bytes.into())]))
}

/// `body`, failing with [`BlobError::TooLarge`] at the chunk that takes it past `max` bytes.
pub fn capped(body: ByteStream, max: u64) -> ByteStream {
    let mut seen = 0u64;
    Box::pin(body.map(move |chunk| {
        let chunk = chunk?;
        seen = seen.saturating_add(chunk.len() as u64);
        if seen > max {
            Err(BlobError::TooLarge { max })
        } else {
            Ok(chunk)
        }
    }))
}

/// Read a whole body of at most `max` bytes into memory.
///
/// # Errors
///
/// [`BlobError::TooLarge`] past `max`, or the body's own error.
pub async fn collect(body: ByteStream, max: u64) -> Result<Bytes, BlobError> {
    let mut body = capped(body, max);
    let mut all = BytesMut::new();
    while let Some(chunk) = body.next().await {
        all.extend_from_slice(&chunk?);
    }
    Ok(all.freeze())
}

/// What [`BlobStore::put`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stored {
    /// Bytes written.
    pub size: u64,
    /// The sha256 of those bytes.
    pub digest: BlobDigest,
}

/// What the store knows about a blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobMeta {
    /// Its key.
    pub key: BlobKey,
    /// Its size in bytes.
    pub size: u64,
    /// When it was last written, by the store's clock.
    pub modified: OffsetDateTime,
}

/// A blob, or a part of it, being read.
pub struct BlobRead {
    /// The size of the whole blob.
    pub size: u64,
    /// The positions `body` covers.
    pub range: Range<u64>,
    /// The bytes.
    pub body: ByteStream,
}

impl fmt::Debug for BlobRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobRead")
            .field("size", &self.size)
            .field("range", &self.range)
            .finish_non_exhaustive()
    }
}

/// Where blobs live. `testkit::contract` states the behaviour every implementation shares.
#[async_trait]
pub trait BlobStore: Send + Sync + fmt::Debug {
    /// Write `body` under `key`, replacing what was there. A reader sees the old or the new blob, never a part:
    /// when `body` fails, nothing is written.
    ///
    /// # Errors
    ///
    /// The body's error, or [`BlobError::Backend`].
    async fn put(&self, key: &BlobKey, body: ByteStream) -> Result<Stored, BlobError>;

    /// Copy the blob at `from` to `to`, replacing what was there; `from` stays.
    ///
    /// # Errors
    ///
    /// [`BlobError::NotFound`] when `from` is absent, or [`BlobError::Backend`].
    async fn copy(&self, from: &BlobKey, to: &BlobKey) -> Result<(), BlobError>;

    /// Read the blob, or the part `range` selects.
    ///
    /// # Errors
    ///
    /// [`BlobError::NotFound`], [`BlobError::RangeNotSatisfiable`] or [`BlobError::Backend`].
    async fn get(&self, key: &BlobKey, range: Option<ByteRange>) -> Result<BlobRead, BlobError>;

    /// Size and write time of the blob.
    ///
    /// # Errors
    ///
    /// [`BlobError::NotFound`] or [`BlobError::Backend`].
    async fn head(&self, key: &BlobKey) -> Result<BlobMeta, BlobError>;

    /// Remove the blob; an absent key is not an error.
    ///
    /// # Errors
    ///
    /// [`BlobError::Backend`].
    async fn delete(&self, key: &BlobKey) -> Result<(), BlobError>;

    /// Every blob of `area`, sorted by key. The whole list is held in memory.
    ///
    /// # Errors
    ///
    /// [`BlobError::Backend`].
    async fn list(&self, area: Area) -> Result<Vec<BlobMeta>, BlobError>;

    /// Is there a blob at `key`?
    ///
    /// # Errors
    ///
    /// [`BlobError::Backend`].
    async fn exists(&self, key: &BlobKey) -> Result<bool, BlobError> {
        match self.head(key).await {
            Ok(_) => Ok(true),
            Err(BlobError::NotFound(_)) => Ok(false),
            Err(other) => Err(other),
        }
    }
}
