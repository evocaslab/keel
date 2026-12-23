//! [`S3Store`]: the port over an S3-compatible object store, through the `object_store` crate.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt};
use object_store::aws::AmazonS3Builder;
use object_store::path::Path;
use object_store::{
    GetOptions, GetRange, MultipartUpload, ObjectMeta, ObjectStore, ObjectStoreExt,
};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use super::{
    Area, BlobDigest, BlobError, BlobKey, BlobMeta, BlobRead, BlobStore, ByteRange, ByteStream,
    Stored, resolve_range,
};
use crate::config::Secret;

/// The size of one multipart part: the smallest S3 allows. With its 10 000 parts, one blob holds up to 48 GiB.
const PART_SIZE: usize = 5 * 1024 * 1024;

/// Where an [`S3Store`] writes. keel reads no environment: the service fills this from its own configuration.
#[derive(Debug, Clone)]
pub struct S3Config {
    /// The bucket; it must exist.
    pub bucket: String,
    /// The region; a self-hosted store usually accepts `us-east-1`.
    pub region: String,
    /// The URL of a store that is not AWS, addressed path-style; `None` for AWS.
    pub endpoint: Option<String>,
    /// The access key id.
    pub access_key_id: Secret<String>,
    /// The secret access key.
    pub secret_access_key: Secret<String>,
    /// Allow a plain `http://` endpoint: only for a store on the same host or a private network.
    pub allow_http: bool,
}

/// A [`BlobStore`] in one bucket. A body over 5 MiB is sent as a multipart upload, aborted when it fails.
///
/// [`BlobStore::copy`] is one server-side copy, which S3 limits to 5 GiB.
pub struct S3Store {
    inner: Arc<dyn ObjectStore>,
}

impl S3Store {
    /// A store for `config`. Nothing is sent yet.
    ///
    /// # Errors
    ///
    /// [`BlobError::Backend`] when the configuration is not usable (an empty bucket, a malformed endpoint).
    pub fn new(config: &S3Config) -> Result<Self, BlobError> {
        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(&config.bucket)
            .with_region(&config.region)
            .with_access_key_id(config.access_key_id.expose())
            .with_secret_access_key(config.secret_access_key.expose())
            .with_allow_http(config.allow_http);
        if let Some(endpoint) = &config.endpoint {
            builder = builder.with_endpoint(endpoint);
        }
        let inner = builder.build().map_err(backend)?;
        Ok(Self {
            inner: Arc::new(inner),
        })
    }

    async fn upload(
        &self,
        path: &Path,
        mut body: ByteStream,
        upload: &mut Option<Box<dyn MultipartUpload>>,
    ) -> Result<Stored, BlobError> {
        let mut hasher = Sha256::new();
        let mut size = 0u64;
        let mut buffer = BytesMut::new();
        while let Some(chunk) = body.next().await {
            let chunk: Bytes = chunk?;
            hasher.update(&chunk);
            size += chunk.len() as u64;
            buffer.extend_from_slice(&chunk);
            while buffer.len() >= PART_SIZE {
                let part = buffer.split_to(PART_SIZE).freeze();
                let open = match upload {
                    Some(open) => open,
                    None => upload.insert(self.inner.put_multipart(path).await.map_err(backend)?),
                };
                open.put_part(part.into()).await.map_err(backend)?;
            }
        }
        if let Some(open) = upload {
            if !buffer.is_empty() {
                open.put_part(buffer.freeze().into())
                    .await
                    .map_err(backend)?;
            }
            open.complete().await.map_err(backend)?;
        } else {
            self.inner
                .put(path, buffer.freeze().into())
                .await
                .map_err(backend)?;
        }
        Ok(Stored {
            size,
            digest: BlobDigest::from_hasher(hasher),
        })
    }
}

impl fmt::Debug for S3Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Store").finish_non_exhaustive()
    }
}

fn backend(error: object_store::Error) -> BlobError {
    BlobError::Backend(Box::new(error))
}

/// `backend`, with a missing object named by the caller's key.
fn at(key: &BlobKey) -> impl FnOnce(object_store::Error) -> BlobError {
    move |error| match error {
        object_store::Error::NotFound { .. } => BlobError::NotFound(key.clone()),
        other => backend(other),
    }
}

fn path(key: &BlobKey) -> Path {
    Path::from(key.as_str())
}

fn meta(key: BlobKey, object: &ObjectMeta) -> Result<BlobMeta, BlobError> {
    let modified = OffsetDateTime::from_unix_timestamp(object.last_modified.timestamp())
        .map_err(|e| BlobError::Backend(Box::new(e)))?
        + time::Duration::nanoseconds(i64::from(object.last_modified.timestamp_subsec_nanos()));
    Ok(BlobMeta {
        key,
        size: object.size,
        modified,
    })
}

#[async_trait]
impl BlobStore for S3Store {
    async fn put(&self, key: &BlobKey, body: ByteStream) -> Result<Stored, BlobError> {
        let mut upload = None;
        let result = self.upload(&path(key), body, &mut upload).await;
        if result.is_err()
            && let Some(mut open) = upload
        {
            // The upload's own error is the one to report; the bucket's lifecycle rule removes what stays.
            let _ignored = open.abort().await;
        }
        result
    }

    async fn copy(&self, from: &BlobKey, to: &BlobKey) -> Result<(), BlobError> {
        self.inner
            .copy(&path(from), &path(to))
            .await
            .map_err(at(from))
    }

    async fn get(&self, key: &BlobKey, range: Option<ByteRange>) -> Result<BlobRead, BlobError> {
        let mut options = GetOptions::default();
        if range.is_some() {
            // A suffix and the 416 case both need the size before the request.
            let size = self.head(key).await?.size;
            options.range = Some(GetRange::Bounded(resolve_range(range, size)?));
        }
        let result = self
            .inner
            .get_opts(&path(key), options)
            .await
            .map_err(at(key))?;
        Ok(BlobRead {
            size: result.meta.size,
            range: result.range.clone(),
            body: Box::pin(result.into_stream().map_err(backend)),
        })
    }

    async fn head(&self, key: &BlobKey) -> Result<BlobMeta, BlobError> {
        let object = self.inner.head(&path(key)).await.map_err(at(key))?;
        meta(key.clone(), &object)
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), BlobError> {
        match self.inner.delete(&path(key)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(other) => Err(backend(other)),
        }
    }

    async fn list(&self, area: Area) -> Result<Vec<BlobMeta>, BlobError> {
        let prefix = Path::from(area.as_str());
        let mut objects = self.inner.list(Some(&prefix));
        let mut blobs = Vec::new();
        while let Some(object) = objects.try_next().await.map_err(backend)? {
            // An object someone else put into the bucket under a name that is not a key is not a blob.
            if let Ok(key) = object.location.as_ref().parse::<BlobKey>() {
                blobs.push(meta(key, &object)?);
            }
        }
        blobs.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(blobs)
    }
}

// The adapter against `object_store`'s in-memory store, so its logic runs without a server.
#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_adapter_passes_the_contract_in_memory() -> Result<(), BlobError> {
        let store = S3Store {
            inner: Arc::new(object_store::memory::InMemory::new()),
        };
        crate::blob::testkit::contract(&store).await
    }
}
