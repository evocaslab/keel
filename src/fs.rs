//! Atomic file writes: a reader sees the old or the new content, never a torn file.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// How [`atomic_write`] creates the file and its folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// Unix permission bits of the new file, set at creation (so never briefly wider); `None`: the umask default.
    pub file: Option<u32>,
    /// Unix permission bits of missing parent folders; `None`: the umask default. Existing folders are untouched.
    pub dir: Option<u32>,
    /// Sync the file before the rename and the folder after it (durable across a power loss, slower).
    pub fsync: bool,
}

impl Mode {
    /// For secrets: file `0600`, folders `0700`, fsync on.
    #[must_use]
    pub fn private() -> Self {
        Self {
            file: Some(0o600),
            dir: Some(0o700),
            fsync: true,
        }
    }
}

/// Write `bytes` to `path` atomically.
///
/// The bytes go to a temp file in the same folder (`create_new`, so no clobbering and no symlink following; the
/// mode is set at creation on unix), are synced when `mode.fsync`, and the file is renamed over `path`; the folder
/// is then synced. On any error the temp file this call created is removed and `path` is unchanged. A process
/// killed during a write can leave its temp file behind.
///
/// Symlinks: a symlink at `path` is **replaced** by the new file, not followed (the rename swaps the directory
/// entry), so a planted link cannot redirect the write; keep the target out of untrusted folders anyway.
///
/// The result is a new file: the permissions and owner of a file already at `path` are not carried over, so pass
/// [`Mode::file`] (or [`Mode::private`]) when the file must not be readable by others.
///
/// # Errors
///
/// Any I/O error from creating the folder, writing, syncing or renaming.
///
/// # Examples
///
/// ```no_run
/// use keel::fs::{Mode, atomic_write};
///
/// atomic_write(std::path::Path::new("state/token"), b"value", Mode::private())?;
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn atomic_write(path: &Path, bytes: &[u8], mode: Mode) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?
        .to_string_lossy()
        .into_owned();
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    if let Some(dir) = mode.dir {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(dir);
    }
    builder.create(parent)?;

    let (temp, file) = create_temp(parent, &name, mode)?;
    let result = write_and_rename(file, &temp, path, parent, bytes, mode);
    if result.is_err() {
        // Best effort: the original error is the one to report.
        drop(fs::remove_file(&temp));
    }
    result
}

/// How many taken temp names are skipped before the write fails.
const TEMP_ATTEMPTS: u32 = 1024;

/// How many bytes of the target name a temp name repeats, leaving room for the process id, counter and suffix.
const TEMP_STEM_BYTES: usize = 200;

/// A new temp file next to the target. A taken name (left by a killed process with the same id, or in use by one in
/// another container) is skipped and never removed.
fn create_temp(parent: &Path, name: &str, mode: Mode) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(file) = mode.file {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(file);
    }
    #[cfg(not(unix))]
    let _ = mode;
    // A file name is at most 255 bytes on the common file systems, so a long target name is cut in the temp name.
    let mut end = name.len().min(TEMP_STEM_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let stem = &name[..end];
    let mut attempt = 1;
    loop {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".{stem}.{}.{unique}.tmp", std::process::id()));
        match options.open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < TEMP_ATTEMPTS => {
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

fn write_and_rename(
    mut file: File,
    temp: &Path,
    path: &Path,
    parent: &Path,
    bytes: &[u8],
    mode: Mode,
) -> io::Result<()> {
    file.write_all(bytes)?;
    if mode.fsync {
        file.sync_all()?;
    }
    drop(file);
    fs::rename(temp, path)?;
    #[cfg(unix)]
    if mode.fsync {
        File::open(parent)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = parent;
    Ok(())
}
