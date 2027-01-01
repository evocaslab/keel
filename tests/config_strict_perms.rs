//! `strict_perms` judges the file that is read, not whatever the path named a moment earlier.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use keel::config::env_or_file;

fn key_file(path: &Path, text: &str, mode: u32) {
    fs::write(path, text).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}

#[test]
fn a_file_swapped_during_the_read_never_passes_the_permission_check() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("strict-perms-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("dir");
    let (private, open) = (dir.join("private"), dir.join("open"));
    let (link, next) = (dir.join("link"), dir.join("next"));
    key_file(&private, "private", 0o600);
    key_file(&open, "open", 0o644);
    symlink(&private, &link).expect("link");
    let name = link.to_str().expect("utf-8 path").to_owned();
    let done = AtomicBool::new(false);
    let leaked = std::thread::scope(|scope| {
        scope.spawn(|| {
            for target in [&open, &private].into_iter().cycle() {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                symlink(target, &next).expect("link");
                fs::rename(&next, &link).expect("swap");
            }
        });
        let get = |n: &str| (n == "KEY_FILE").then(|| name.clone());
        let leaked = (0..50_000).any(|_| {
            env_or_file(&get, "KEY", true)
                .is_ok_and(|secret| secret.is_some_and(|s| s.expose() == "open"))
        });
        done.store(true, Ordering::Relaxed);
        leaked
    });
    fs::remove_dir_all(&dir).expect("clean up");
    assert!(!leaked, "a file readable by others was accepted");
}
