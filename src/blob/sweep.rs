//! Removing uploads that never finished.

use time::Duration;

use super::{Area, BlobError, BlobStore};
use crate::clock::Clock;

/// Delete every blob of [`Area::Staging`] written `max_age` ago or earlier, and return how many.
///
/// Run it on a timer (hourly, with `max_age` of a day or more, far longer than the slowest upload). Quarantine and
/// published blobs are never touched. An S3 store also holds the parts of an unfinished multipart upload, which no
/// listing shows: give the bucket an `AbortIncompleteMultipartUpload` lifecycle rule for those.
///
/// # Errors
///
/// The first [`BlobError`] of the listing or of a delete; the next run takes up what is left.
pub async fn sweep_staging(
    store: &dyn BlobStore,
    clock: &dyn Clock,
    max_age: Duration,
) -> Result<usize, BlobError> {
    let now = clock.now();
    let mut removed = 0;
    for blob in store.list(Area::Staging).await? {
        if now - blob.modified >= max_age {
            store.delete(&blob.key).await?;
            removed += 1;
        }
    }
    Ok(removed)
}
