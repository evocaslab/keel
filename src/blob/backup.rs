//! Backing a store up into a folder and back, checked by a manifest of sha256 digests.
//!
//! The folder holds `blobs/<sha256>` (equal content once) and `manifest`. The manifest is written last, so a folder
//! with one is a finished export. Back up the database first and the blobs after it, then ask
//! [`Manifest::missing`] whether every row's blob is in the export.
//!
//! File I/O is blocking: run these from a maintenance command, not from a request handler.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::str::FromStr;

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use sha2::{Digest, Sha256};

use super::{Area, BlobDigest, BlobError, BlobKey, BlobStore, ByteStream};
use crate::fs::{Mode, atomic_write};

/// The first line of a manifest file: its format and version.
const HEADER: &str = "keel-blob-manifest 1";

/// The name of the manifest in the export folder.
pub const MANIFEST_FILE: &str = "manifest";

/// One blob of an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    /// Where the blob was, and where an import puts it.
    pub key: BlobKey,
    /// Its size in bytes.
    pub size: u64,
    /// The sha256 of its bytes.
    pub digest: BlobDigest,
}

/// What an export holds. `Display` and `FromStr` are the file format: a header line, one `<sha256> <size> <key>`
/// line per blob and a last line `end <count>`, so a cut file is refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    /// The blobs, in the order they were exported.
    pub entries: Vec<ManifestEntry>,
}

impl Manifest {
    /// The keys of `rows` (what the database refers to) that the export does not hold.
    #[must_use]
    pub fn missing<'a>(&self, rows: impl IntoIterator<Item = &'a BlobKey>) -> Vec<&'a BlobKey> {
        let held: BTreeSet<&BlobKey> = self.entries.iter().map(|entry| &entry.key).collect();
        rows.into_iter().filter(|key| !held.contains(key)).collect()
    }
}

impl fmt::Display for Manifest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{HEADER}")?;
        for entry in &self.entries {
            writeln!(f, "{} {} {}", entry.digest, entry.size, entry.key)?;
        }
        writeln!(f, "end {}", self.entries.len())
    }
}

impl FromStr for Manifest {
    type Err = BlobError;

    fn from_str(text: &str) -> Result<Self, BlobError> {
        let invalid = BlobError::InvalidManifest;
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            return Err(invalid("not a manifest of version 1"));
        }
        let mut entries = Vec::new();
        for line in lines.by_ref() {
            if let Some(count) = line.strip_prefix("end ") {
                return if count.parse() == Ok(entries.len()) && lines.next().is_none() {
                    Ok(Self { entries })
                } else {
                    Err(invalid("the last line does not match"))
                };
            }
            let mut fields = line.splitn(3, ' ');
            let (Some(digest), Some(size), Some(key)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(invalid("a line is not `<sha256> <size> <key>`"));
            };
            entries.push(ManifestEntry {
                digest: digest.parse()?,
                size: size
                    .parse()
                    .map_err(|_| invalid("a size is not a number"))?,
                key: key.parse()?,
            });
        }
        Err(invalid("cut short: no `end` line"))
    }
}

fn io_error(error: io::Error) -> BlobError {
    BlobError::Backend(Box::new(error))
}

/// A new file that only its owner reads: uploads are private.
fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Write every blob of `areas` into `dir` (created when missing) and return the manifest written there.
///
/// A blob deleted between the listing and its read is left out.
///
/// # Errors
///
/// A [`BlobError`] of the store, or [`BlobError::Backend`] for a file that cannot be written. No manifest is
/// written then.
pub async fn export(
    store: &dyn BlobStore,
    areas: &[Area],
    dir: &Path,
) -> Result<Manifest, BlobError> {
    let blobs = dir.join("blobs");
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&blobs).map_err(io_error)?;
    let part = blobs.join(".part");
    let mut manifest = Manifest::default();
    for &area in areas {
        for blob in store.list(area).await? {
            let mut body = match store.get(&blob.key, None).await {
                Ok(read) => read.body,
                Err(BlobError::NotFound(_)) => continue,
                Err(other) => return Err(other),
            };
            let mut file = create_private(&part).map_err(io_error)?;
            let mut hasher = Sha256::new();
            let mut size = 0u64;
            while let Some(chunk) = body.next().await {
                let chunk = chunk?;
                hasher.update(&chunk);
                size += chunk.len() as u64;
                file.write_all(&chunk).map_err(io_error)?;
            }
            file.sync_all().map_err(io_error)?;
            let digest = BlobDigest::from_hasher(hasher);
            fs::rename(&part, blobs.join(digest.to_string())).map_err(io_error)?;
            manifest.entries.push(ManifestEntry {
                key: blob.key,
                size,
                digest,
            });
        }
    }
    File::open(&blobs)
        .and_then(|folder| folder.sync_all())
        .map_err(io_error)?;
    atomic_write(
        &dir.join(MANIFEST_FILE),
        manifest.to_string().as_bytes(),
        Mode::private(),
    )
    .map_err(io_error)?;
    Ok(manifest)
}

/// The bytes of `file`, ending in [`BlobError::Corrupt`] unless they are what `entry` says.
fn checked(file: File, entry: ManifestEntry) -> ByteStream {
    let state = Some((file, Sha256::new(), 0u64, entry));
    Box::pin(stream::unfold(state, |state| async move {
        let (mut file, mut hasher, size, entry) = state?;
        let mut buffer = vec![0; 64 * 1024];
        match file.read(&mut buffer) {
            Err(error) => Some((Err(io_error(error)), None)),
            Ok(0) => {
                if size == entry.size && BlobDigest::from_hasher(hasher) == entry.digest {
                    None
                } else {
                    Some((Err(BlobError::Corrupt(entry.key)), None))
                }
            }
            Ok(n) => {
                buffer.truncate(n);
                hasher.update(&buffer);
                let next = Some((file, hasher, size + n as u64, entry));
                Some((Ok(Bytes::from(buffer)), next))
            }
        }
    }))
}

/// Put every blob of the export in `dir` back into `store` under its key, and return the manifest.
///
/// Each blob is checked against its digest while it is read: a damaged one is not stored.
///
/// # Errors
///
/// [`BlobError::InvalidManifest`], [`BlobError::Corrupt`] for a damaged blob, [`BlobError::Backend`] for a missing
/// file, or the store's error. Blobs before the failing one are already in the store.
pub async fn import(store: &dyn BlobStore, dir: &Path) -> Result<Manifest, BlobError> {
    let manifest: Manifest = fs::read_to_string(dir.join(MANIFEST_FILE))
        .map_err(io_error)?
        .parse()?;
    for entry in &manifest.entries {
        let file =
            File::open(dir.join("blobs").join(entry.digest.to_string())).map_err(io_error)?;
        store.put(&entry.key, checked(file, entry.clone())).await?;
    }
    Ok(manifest)
}
