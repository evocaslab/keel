//! A temp file left by a killed process must not break later writes. A test binary of its own, so the process-wide
//! temp counter starts at zero.

use std::fs;

use keel::fs::{Mode, atomic_write};

#[test]
fn a_left_over_temp_file_neither_fails_the_write_nor_is_removed() {
    let dir = std::env::temp_dir().join(format!("keel-stale-temp-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("dir");
    // A restarted container has the same process id, so the names repeat.
    let stale: Vec<_> = (0..3)
        .map(|n| dir.join(format!(".key.{}.{n}.tmp", std::process::id())))
        .collect();
    for path in &stale {
        fs::write(path, b"other writer").expect("stale");
    }
    atomic_write(&dir.join("key"), b"new", Mode::private()).expect("write");
    assert_eq!(fs::read(dir.join("key")).expect("read"), b"new");
    for path in &stale {
        assert_eq!(fs::read(path).expect("untouched"), b"other writer");
    }
    fs::remove_dir_all(&dir).expect("clean up");
}
