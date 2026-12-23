//! The behaviour every [`BlobStore`] shares, as one function a store's test calls.

use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use futures_util::stream;

use super::{
    Area, BlobDigest, BlobError, BlobKey, BlobStore, ByteRange, ByteStream, bytes_stream, capped,
    collect,
};
use crate::clock::{Clock, SystemClock};

/// Long enough to make a multipart store send several parts.
const LARGE: usize = 11 * 1024 * 1024 + 7;

static RUN: AtomicU64 = AtomicU64::new(0);

/// Check `store` against the port's promises. It writes only keys under `<area>/contract-<unique>/` and removes
/// them, so the store may hold other blobs; it moves about 40 MiB.
///
/// # Errors
///
/// A [`BlobError`] the store returned where the port promises success.
///
/// # Panics
///
/// When a promise is broken; the message says which.
pub async fn contract(store: &dyn BlobStore) -> Result<(), BlobError> {
    let run = format!(
        "contract-{}-{}-{}",
        SystemClock.now().unix_timestamp_nanos(),
        std::process::id(),
        RUN.fetch_add(1, Ordering::Relaxed)
    );
    let key = |area, name: &str| BlobKey::new(area, &format!("{run}/{name}"));
    round_trip(store, &key(Area::Staging, "small")?).await?;
    ranges(store, &key(Area::Staging, "ranged")?).await?;
    empty(store, &key(Area::Staging, "empty")?).await?;
    large(store, &key(Area::Staging, "large")?).await?;
    copy_and_list(
        store,
        &key(Area::Staging, "source")?,
        &key(Area::Quarantine, "copy")?,
    )
    .await?;
    absent(store, &key(Area::Published, "absent")?).await?;
    failed_put(store, &key(Area::Staging, "failed")?).await?;
    for area in Area::ALL {
        for blob in store.list(area).await? {
            if blob.key.as_str().contains(&run) {
                store.delete(&blob.key).await?;
            }
        }
    }
    Ok(())
}

async fn read(
    store: &dyn BlobStore,
    key: &BlobKey,
    range: Option<ByteRange>,
) -> Result<Bytes, BlobError> {
    collect(store.get(key, range).await?.body, u64::MAX).await
}

/// `data` as a body of chunks of `size` bytes.
fn chunked(data: &Bytes, size: usize) -> ByteStream {
    let data = data.clone();
    let chunks: Vec<_> = (0..data.len())
        .step_by(size)
        .map(|at| Ok(data.slice(at..data.len().min(at + size))))
        .collect();
    Box::pin(stream::iter(chunks))
}

async fn round_trip(store: &dyn BlobStore, key: &BlobKey) -> Result<(), BlobError> {
    let stored = store.put(key, bytes_stream(&b"first"[..])).await?;
    assert_eq!(stored.size, 5, "put reports the size");
    assert_eq!(
        stored.digest,
        BlobDigest::of(b"first"),
        "put reports the sha256 of the bytes"
    );
    assert_eq!(
        read(store, key, None).await?,
        "first",
        "get returns the bytes"
    );
    let meta = store.head(key).await?;
    assert_eq!(
        (&meta.key, meta.size),
        (key, 5),
        "head names the key and size"
    );
    assert!(store.exists(key).await?, "a stored blob exists");
    store.put(key, bytes_stream(&b"second"[..])).await?;
    assert_eq!(read(store, key, None).await?, "second", "put replaces");
    store.delete(key).await?;
    assert!(!store.exists(key).await?, "a deleted blob is gone");
    Ok(())
}

async fn ranges(store: &dyn BlobStore, key: &BlobKey) -> Result<(), BlobError> {
    store.put(key, bytes_stream(&b"0123456789"[..])).await?;
    for (range, at, text) in [
        (ByteRange::Inclusive { first: 2, last: 4 }, 2..5, "234"),
        (ByteRange::Inclusive { first: 8, last: 99 }, 8..10, "89"),
        (ByteRange::From(7), 7..10, "789"),
        (ByteRange::Suffix(3), 7..10, "789"),
        (ByteRange::Suffix(99), 0..10, "0123456789"),
    ] {
        let got = store.get(key, Some(range)).await?;
        assert_eq!((got.size, got.range), (10, at), "positions of {range:?}");
        assert_eq!(
            collect(got.body, u64::MAX).await?,
            text,
            "bytes of {range:?}"
        );
    }
    for range in [
        ByteRange::From(10),
        ByteRange::Suffix(0),
        ByteRange::Inclusive { first: 5, last: 4 },
    ] {
        assert!(
            matches!(
                store.get(key, Some(range)).await,
                Err(BlobError::RangeNotSatisfiable { size: 10 })
            ),
            "{range:?} selects nothing"
        );
    }
    Ok(())
}

async fn empty(store: &dyn BlobStore, key: &BlobKey) -> Result<(), BlobError> {
    let stored = store.put(key, bytes_stream(Bytes::new())).await?;
    assert_eq!(stored.digest, BlobDigest::of(b""), "digest of nothing");
    assert!(read(store, key, None).await?.is_empty(), "an empty blob");
    assert!(
        matches!(
            store.get(key, Some(ByteRange::From(0))).await,
            Err(BlobError::RangeNotSatisfiable { size: 0 })
        ),
        "an empty blob has no byte to range over"
    );
    Ok(())
}

async fn large(store: &dyn BlobStore, key: &BlobKey) -> Result<(), BlobError> {
    let data: Bytes = (0..LARGE)
        .map(|i| u8::try_from(i % 251).unwrap_or_default())
        .collect::<Vec<_>>()
        .into();
    let stored = store.put(key, chunked(&data, 700_001)).await?;
    assert_eq!(stored.size, data.len() as u64, "size of a large blob");
    assert_eq!(
        stored.digest,
        BlobDigest::of(&data),
        "digest of a large blob"
    );
    assert!(
        read(store, key, None).await? == data,
        "the bytes of a large blob"
    );
    let across = ByteRange::Inclusive {
        first: 5 * 1024 * 1024 - 3,
        last: 5 * 1024 * 1024 + 3,
    };
    assert_eq!(
        read(store, key, Some(across)).await?,
        data.slice(5 * 1024 * 1024 - 3..5 * 1024 * 1024 + 4),
        "a range across a part boundary"
    );
    Ok(())
}

async fn copy_and_list(
    store: &dyn BlobStore,
    from: &BlobKey,
    to: &BlobKey,
) -> Result<(), BlobError> {
    store.put(from, bytes_stream(&b"copied"[..])).await?;
    store.copy(from, to).await?;
    assert_eq!(read(store, to, None).await?, "copied", "copy writes");
    assert!(store.exists(from).await?, "copy keeps the source");
    for (key, other) in [(from, to), (to, from)] {
        let listed = store.list(key.area()).await?;
        assert!(
            listed.iter().any(|b| b.key == *key && b.size == 6),
            "list({:?}) names its blobs",
            key.area()
        );
        assert!(
            listed.iter().all(|b| b.key != *other),
            "list({:?}) keeps to its area",
            key.area()
        );
        assert!(
            listed.windows(2).all(|pair| pair[0].key < pair[1].key),
            "list is sorted"
        );
    }
    Ok(())
}

async fn absent(store: &dyn BlobStore, key: &BlobKey) -> Result<(), BlobError> {
    assert!(!store.exists(key).await?, "nothing there");
    assert!(
        matches!(store.head(key).await, Err(BlobError::NotFound(_))),
        "head of nothing"
    );
    assert!(
        matches!(store.get(key, None).await, Err(BlobError::NotFound(_))),
        "get of nothing"
    );
    assert!(
        matches!(
            store.get(key, Some(ByteRange::From(0))).await,
            Err(BlobError::NotFound(_))
        ),
        "ranged get of nothing"
    );
    let target = BlobKey::new(key.area(), "contract-never-written")?;
    assert!(
        matches!(store.copy(key, &target).await, Err(BlobError::NotFound(_))),
        "copy of nothing"
    );
    store.delete(key).await?;
    Ok(())
}

async fn failed_put(store: &dyn BlobStore, key: &BlobKey) -> Result<(), BlobError> {
    let data = Bytes::from(vec![7; LARGE]);
    for (cap, body) in [
        (3, bytes_stream(&b"four"[..])),
        (LARGE as u64 - 1, chunked(&data, 1024 * 1024)),
    ] {
        assert!(
            matches!(
                store.put(key, capped(body, cap)).await,
                Err(BlobError::TooLarge { .. })
            ),
            "the body's error is put's error"
        );
        assert!(!store.exists(key).await?, "a failed put writes nothing");
    }
    store.put(key, bytes_stream(&b"kept"[..])).await?;
    let failing = capped(chunked(&data, 1024 * 1024), LARGE as u64 - 1);
    assert!(store.put(key, failing).await.is_err(), "it fails again");
    assert_eq!(
        read(store, key, None).await?,
        "kept",
        "a failed put keeps the old blob"
    );
    Ok(())
}
