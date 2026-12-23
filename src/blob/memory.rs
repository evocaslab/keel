//! [`MemoryStore`]: blobs in a map, for tests and development.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use bytes::Bytes;
use time::OffsetDateTime;

use super::{
    Area, BlobDigest, BlobError, BlobKey, BlobMeta, BlobRead, BlobStore, ByteRange, ByteStream,
    Stored, bytes_stream, collect, resolve_range,
};
use crate::clock::{Clock, SystemClock};

/// A [`BlobStore`] that keeps everything in memory; nothing survives the process.
pub struct MemoryStore {
    blobs: Mutex<BTreeMap<BlobKey, (Bytes, OffsetDateTime)>>,
    clock: Arc<dyn Clock>,
}

impl MemoryStore {
    /// An empty store on the system clock.
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// An empty store whose write times come from `clock`.
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            blobs: Mutex::default(),
            clock,
        }
    }

    fn blobs(&self) -> MutexGuard<'_, BTreeMap<BlobKey, (Bytes, OffsetDateTime)>> {
        self.blobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn entry(&self, key: &BlobKey) -> Result<(Bytes, OffsetDateTime), BlobError> {
        self.blobs()
            .get(key)
            .cloned()
            .ok_or_else(|| BlobError::NotFound(key.clone()))
    }
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("blobs", &self.blobs().len())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl BlobStore for MemoryStore {
    async fn put(&self, key: &BlobKey, body: ByteStream) -> Result<Stored, BlobError> {
        let bytes = collect(body, u64::MAX).await?;
        let stored = Stored {
            size: bytes.len() as u64,
            digest: BlobDigest::of(&bytes),
        };
        self.blobs().insert(key.clone(), (bytes, self.clock.now()));
        Ok(stored)
    }

    async fn copy(&self, from: &BlobKey, to: &BlobKey) -> Result<(), BlobError> {
        let (bytes, _) = self.entry(from)?;
        self.blobs().insert(to.clone(), (bytes, self.clock.now()));
        Ok(())
    }

    async fn get(&self, key: &BlobKey, range: Option<ByteRange>) -> Result<BlobRead, BlobError> {
        let (bytes, _) = self.entry(key)?;
        let size = bytes.len() as u64;
        let range = resolve_range(range, size)?;
        // Both ends are at most `bytes.len()`, so they fit a `usize`.
        let start = usize::try_from(range.start).unwrap_or(usize::MAX);
        let end = usize::try_from(range.end).unwrap_or(usize::MAX);
        Ok(BlobRead {
            size,
            range,
            body: bytes_stream(bytes.slice(start..end)),
        })
    }

    async fn head(&self, key: &BlobKey) -> Result<BlobMeta, BlobError> {
        let (bytes, modified) = self.entry(key)?;
        Ok(BlobMeta {
            key: key.clone(),
            size: bytes.len() as u64,
            modified,
        })
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), BlobError> {
        self.blobs().remove(key);
        Ok(())
    }

    async fn list(&self, area: Area) -> Result<Vec<BlobMeta>, BlobError> {
        Ok(self
            .blobs()
            .iter()
            .filter(|(key, _)| key.area() == area)
            .map(|(key, (bytes, modified))| BlobMeta {
                key: key.clone(),
                size: bytes.len() as u64,
                modified: *modified,
            })
            .collect())
    }
}
