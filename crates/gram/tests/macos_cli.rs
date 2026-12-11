#![cfg(target_os = "macos")]

use std::process::Command;

#[test]
fn desktop_commands_fail_before_touching_the_user_directory() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["daemon"][..],
        &["trigger", "fix"],
        &["settings"],
        &["setup", "--yes"],
        &["mute"],
        &["reset", "--yes", "--purge"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_gram"))
            .args(args)
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim(),
            "gram desktop on macOS: Operation unavailable here",
            "{args:?}",
        );
    }
    assert!(home.path().read_dir().unwrap().next().is_none());
}

#[test]
fn the_developer_binary_prints_its_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .arg("version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn llama_supervisor_rejects_malformed_arguments_without_touching_home() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["__supervise-llama"][..],
        &["__supervise-llama", "not-a-pid", "--", "/bin/true"],
        &["__supervise-llama", "1", "--", "/bin/true"],
        &["__supervise-llama", "12345", "missing-dash"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_gram"))
            .args(args)
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
    }
    assert!(home.path().read_dir().unwrap().next().is_none());
}
