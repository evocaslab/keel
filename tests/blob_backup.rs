//! Export and import of a store through `blob::backup`.

use std::fs;
use std::path::PathBuf;

use keel::blob::backup::{Manifest, export, import};
use keel::blob::{
    Area, BlobDigest, BlobError, BlobKey, BlobStore, MemoryStore, bytes_stream, collect,
};

/// A folder of this test run, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("backup-{name}-{}", std::process::id()));
        let _absent = fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _left = fs::remove_dir_all(&self.0);
    }
}

async fn filled() -> (MemoryStore, BlobKey, BlobKey) {
    let store = MemoryStore::new();
    let published = BlobKey::published(&BlobDigest::of(b"picture"));
    let waiting = BlobKey::new(Area::Quarantine, "u/1").expect("key");
    for (key, body) in [(&published, "picture"), (&waiting, "picture")] {
        store.put(key, bytes_stream(body)).await.expect("put");
    }
    (store, published, waiting)
}

#[tokio::test]
async fn an_export_imports_into_an_empty_store() -> Result<(), BlobError> {
    let (store, published, waiting) = filled().await;
    let folder = Folder::new("round-trip");
    let written = export(&store, &Area::ALL, &folder.0).await?;
    assert_eq!(written.entries.len(), 2);
    assert_eq!(
        fs::read_dir(folder.0.join("blobs")).expect("blobs").count(),
        1,
        "equal content is stored once"
    );
    let restored = MemoryStore::new();
    assert_eq!(import(&restored, &folder.0).await?, written);
    for key in [&published, &waiting] {
        let body = restored.get(key, None).await?.body;
        assert_eq!(collect(body, 100).await?, "picture");
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn exported_files_are_private() -> Result<(), BlobError> {
    use std::os::unix::fs::PermissionsExt;

    let (store, ..) = filled().await;
    let folder = Folder::new("private");
    let written = export(&store, &Area::ALL, &folder.0).await?;
    let blob = folder
        .0
        .join("blobs")
        .join(written.entries[0].digest.to_string());
    for path in [blob, folder.0.join("manifest")] {
        let mode = fs::metadata(path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }
    Ok(())
}

#[tokio::test]
async fn a_damaged_blob_is_refused_and_not_stored() -> Result<(), BlobError> {
    let (store, published, _) = filled().await;
    let folder = Folder::new("damaged");
    let written = export(&store, &[Area::Published], &folder.0).await?;
    let file = folder
        .0
        .join("blobs")
        .join(written.entries[0].digest.to_string());
    fs::write(file, "pictur3").expect("damage");
    let restored = MemoryStore::new();
    let result = import(&restored, &folder.0).await;
    assert!(matches!(result, Err(BlobError::Corrupt(key)) if key == published));
    assert!(!restored.exists(&published).await?);
    Ok(())
}

#[tokio::test]
async fn a_cut_manifest_is_refused_and_missing_rows_are_named() -> Result<(), BlobError> {
    let (store, published, waiting) = filled().await;
    let folder = Folder::new("rows");
    let written = export(&store, &[Area::Published], &folder.0).await?;
    assert_eq!(written.missing([&published, &waiting]), [&waiting]);
    let text = written.to_string();
    assert_eq!(text.parse::<Manifest>()?, written);
    let cut = text.trim_end().rsplit_once('\n').expect("lines").0;
    assert!(matches!(
        cut.parse::<Manifest>(),
        Err(BlobError::InvalidManifest(_))
    ));
    Ok(())
}
