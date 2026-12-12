#![cfg(target_os = "macos")]

use std::process::Command;

#[test]
fn unfinished_commands_fail_before_touching_the_user_directory() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .args(["install-correction-assets", "model.onnx"])
        .env("HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "gram desktop on macOS: Operation unavailable here"
    );
    assert!(home.path().read_dir().unwrap().next().is_none());
}

#[test]
fn doctor_and_declined_report_leave_home_untouched() {
    let home = tempfile::tempdir().unwrap();
    let run = |arg| {
        Command::new(env!("CARGO_BIN_EXE_gram"))
            .arg(arg)
            .env("HOME", home.path())
            .output()
            .unwrap()
    };
    let doctor = run("doctor");
    assert_eq!(
        doctor.status.code(),
        Some(1),
        "bare binary has no bundled assets"
    );
    let text = String::from_utf8_lossy(&doctor.stdout);
    assert!(text.contains("Accessibility:"));
    assert!(text.contains("Correction assets:"));
    assert!(text.contains("Launch at login:"));

    let report = run("report");
    assert!(report.status.success(), "{:?}", report.stderr);
    let text = String::from_utf8_lossy(&report.stdout);
    assert!(text.contains("gram doctor:"));
    assert!(text.contains("Report not sent."));
    assert!(home.path().read_dir().unwrap().next().is_none());
}

#[test]
fn no_arguments_or_a_typo_print_the_usage() {
    for args in [&[][..], &["mutte"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_gram"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).starts_with("Usage: gram daemon"),
            "{args:?}",
        );
    }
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
