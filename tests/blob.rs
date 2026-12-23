//! `BlobStore` implementations against the shared contract.
//!
//! The S3 test needs an S3-compatible server and an existing bucket: set `KEEL_BLOB_S3_ENDPOINT` (and, when they
//! differ from the defaults, `KEEL_BLOB_S3_BUCKET` = `keel-test`, `KEEL_BLOB_S3_ACCESS_KEY` = `keel-test`,
//! `KEEL_BLOB_S3_SECRET_KEY` = `keel-test-secret`, `KEEL_BLOB_S3_REGION` = `us-east-1`). Without it the test says
//! SKIPPED and passes.

use std::io::Write;
use std::sync::Arc;

use keel::blob::testkit::contract;
use keel::blob::{
    Area, BlobError, BlobKey, BlobStore, MemoryStore, S3Config, S3Store, bytes_stream,
    sweep_staging,
};
use keel::clock::FixedClock;
use keel::config::Secret;
use time::{Duration, OffsetDateTime};

#[tokio::test]
async fn the_memory_store_passes_the_contract() -> Result<(), BlobError> {
    contract(&MemoryStore::new()).await
}

#[tokio::test]
async fn the_s3_store_passes_the_contract() -> Result<(), BlobError> {
    let var = |name: &str, default: &str| {
        std::env::var(format!("KEEL_BLOB_S3_{name}"))
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default.to_owned())
    };
    let endpoint = var("ENDPOINT", "");
    if endpoint.is_empty() {
        // Written to the stream itself: the test harness captures `println!`.
        writeln!(
            std::io::stderr(),
            "SKIPPED the_s3_store_passes_the_contract: KEEL_BLOB_S3_ENDPOINT is not set"
        )
        .expect("stderr");
        return Ok(());
    }
    let store = S3Store::new(&S3Config {
        bucket: var("BUCKET", "keel-test"),
        region: var("REGION", "us-east-1"),
        allow_http: endpoint.starts_with("http://"),
        endpoint: Some(endpoint),
        access_key_id: Secret::new(var("ACCESS_KEY", "keel-test")),
        secret_access_key: Secret::new(var("SECRET_KEY", "keel-test-secret")),
    })?;
    contract(&store).await
}

#[tokio::test]
async fn the_sweep_removes_only_old_staging_blobs() -> Result<(), BlobError> {
    let clock = FixedClock::new(OffsetDateTime::UNIX_EPOCH);
    let store = MemoryStore::with_clock(Arc::new(clock.clone()));
    let old = BlobKey::new(Area::Staging, "old")?;
    let waiting = BlobKey::new(Area::Quarantine, "waiting")?;
    for key in [&old, &waiting] {
        store.put(key, bytes_stream(&b"x"[..])).await?;
    }
    clock.advance(Duration::hours(23));
    let young = BlobKey::new(Area::Staging, "young")?;
    store.put(&young, bytes_stream(&b"x"[..])).await?;
    assert_eq!(sweep_staging(&store, &clock, Duration::DAY).await?, 0);
    clock.advance(Duration::hours(1));
    assert_eq!(sweep_staging(&store, &clock, Duration::DAY).await?, 1);
    assert!(!store.exists(&old).await?);
    assert!(store.exists(&young).await? && store.exists(&waiting).await?);
    Ok(())
}
