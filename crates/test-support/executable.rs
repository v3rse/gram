//! Writes the stub programs that tests run. Each test crate includes this file
//! with `#[path]`.
//!
//! Linux refuses to run a file that any process holds open for writing ("text
//! file busy"). Tests run in parallel threads, and a program that one thread
//! starts holds a copy of every open file of the test process until it execs.
//! So the test process must never open a stub for writing: a child process does
//! the write and exits before the stub runs. Writing to a temporary name and
//! renaming does not help, because the file stays the same inode.

#![allow(dead_code)]

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

/// Writes `text` to `path` and makes it executable.
pub fn write_executable(path: &Path, text: &str) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"/bin/cat > "$1" && /bin/chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success(), "writing {path:?}");
}

/// Copies a program to `path`, again without opening it in the test process.
pub fn copy_executable(source: &Path, path: &Path) {
    let status = Command::new("/bin/sh")
        .args(["-c", r#"/bin/cp "$1" "$2" && /bin/chmod 755 "$2""#, "sh"])
        .args([source, path])
        .status()
        .unwrap();
    assert!(status.success(), "copying {source:?} to {path:?}");
}
