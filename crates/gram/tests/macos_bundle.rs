//! Structural and safety checks for the macOS `.app` bundle metadata and dev bundler.

use std::{fs, path::Path, process::Command};

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

fn plist_path() -> std::path::PathBuf {
    repo_root().join("packaging/macos/Info.plist")
}

fn script_path() -> std::path::PathBuf {
    repo_root().join("scripts/mac-dev.sh")
}

fn plist_value_after<'a>(plist: &'a str, key: &str) -> &'a str {
    let needle = format!("<key>{key}</key>");
    let (_, rest) = plist
        .split_once(&needle)
        .unwrap_or_else(|| panic!("missing key {key} in Info.plist"));
    rest.trim_start()
}

fn plist_string(plist: &str, key: &str) -> String {
    let rest = plist_value_after(plist, key);
    let inner = rest
        .strip_prefix("<string>")
        .unwrap_or_else(|| panic!("expected <string> value for {key}"));
    let (value, _) = inner
        .split_once("</string>")
        .unwrap_or_else(|| panic!("unclosed <string> for {key}"));
    value.to_owned()
}

fn plist_bool(plist: &str, key: &str) -> bool {
    let rest = plist_value_after(plist, key);
    if rest.starts_with("<true/>") {
        true
    } else if rest.starts_with("<false/>") {
        false
    } else {
        panic!("expected <true/> or <false/> for {key}");
    }
}

#[test]
fn info_plist_declares_agent_app_identity_and_accessibility_usage() {
    let plist = fs::read_to_string(plist_path()).expect("read packaging/macos/Info.plist");
    assert!(plist.contains("<?xml version=\"1.0\""));
    assert!(plist.contains("<!DOCTYPE plist"));
    assert!(plist.contains("<plist version=\"1.0\">"));

    assert_eq!(
        plist_string(&plist, "CFBundleIdentifier"),
        "io.github.v3rse.gram"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        plist_string(&plist, "CFBundleIdentifier"),
        gram_macos::BUNDLE_ID
    );
    assert_eq!(plist_string(&plist, "CFBundleExecutable"), "gram");
    assert_eq!(plist_string(&plist, "CFBundleName"), "gram");
    assert_eq!(plist_string(&plist, "CFBundleDisplayName"), "gram");
    assert_eq!(plist_string(&plist, "CFBundleIconFile"), "gram");
    assert_eq!(plist_string(&plist, "CFBundlePackageType"), "APPL");
    assert_eq!(plist_string(&plist, "CFBundleInfoDictionaryVersion"), "6.0");
    assert_eq!(
        plist_string(&plist, "CFBundleShortVersionString"),
        "@VERSION@"
    );
    assert_eq!(plist_string(&plist, "CFBundleVersion"), "@VERSION@");
    assert_eq!(plist_string(&plist, "LSMinimumSystemVersion"), "14.0");
    assert_eq!(plist_string(&plist, "NSPrincipalClass"), "NSApplication");
    assert!(plist_bool(&plist, "LSUIElement"));
    assert!(plist_bool(&plist, "NSHighResolutionCapable"));

    let usage = plist_string(&plist, "NSAccessibilityUsageDescription");
    assert!(!usage.trim().is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn info_plist_passes_plutil_lint() {
    let raw = fs::read_to_string(plist_path()).expect("read packaging/macos/Info.plist");
    let rendered = raw.replace("@VERSION@", env!("CARGO_PKG_VERSION"));
    let dir = tempfile::tempdir().unwrap();
    let rendered_path = dir.path().join("Info.plist");
    fs::write(&rendered_path, rendered).unwrap();

    for path in [plist_path(), rendered_path] {
        let output = Command::new("plutil")
            .args(["-lint", "-s"])
            .arg(&path)
            .output()
            .expect("run plutil");
        assert!(
            output.status.success(),
            "plutil -lint failed for {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn mac_dev_script_is_executable_and_avoids_sudo() {
    let path = script_path();
    let script = fs::read_to_string(&path).expect("read scripts/mac-dev.sh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "scripts/mac-dev.sh must be executable");
    }

    assert!(script.contains("packaging/macos/Info.plist"));
    assert!(script.contains("io.github.v3rse.gram"));
    assert!(script.contains("codesign --verify"));
    assert!(!script.contains("prepare-proofbird"));
    assert!(script.contains(r#""$repo/NOTICE" "$repo/LICENSE""#));

    for (idx, line) in script.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        let has_sudo = trimmed
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| word == "sudo");
        assert!(
            !has_sudo,
            "scripts/mac-dev.sh line {} must not invoke sudo: {line}",
            idx + 1
        );
    }
}

#[test]
fn mac_dev_script_prints_usage_on_help() {
    let output = Command::new(script_path())
        .arg("--help")
        .output()
        .expect("run scripts/mac-dev.sh --help");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("--correction-assets"));
    for flag in [
        "--release",
        "--binary",
        "--out",
        "--identity",
        "--ad-hoc",
        "--dmg",
    ] {
        assert!(stdout.contains(flag), "missing {flag} in --help output");
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn mac_dev_script_rejects_non_macos_hosts() {
    let output = Command::new(script_path())
        .output()
        .expect("run scripts/mac-dev.sh on non-macOS");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("macOS"),
        "expected macOS-only error, got: {stderr}"
    );
}
