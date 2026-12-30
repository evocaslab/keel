//! A target name near the file system's limit must still be writable: the temp name has to fit too.

use std::fs;

use keel::fs::{Mode, atomic_write};

#[test]
fn a_name_near_the_length_limit_is_written() {
    let dir = std::env::temp_dir().join(format!("keel-long-name-{}", std::process::id()));
    // 251 bytes, with a two-byte character across the cut.
    let name = format!("{}é{}", "n".repeat(199), "m".repeat(50));
    atomic_write(&dir.join(&name), b"new", Mode::private()).expect("write");
    assert_eq!(fs::read(dir.join(&name)).expect("read"), b"new");
    fs::remove_dir_all(&dir).expect("clean up");
}
