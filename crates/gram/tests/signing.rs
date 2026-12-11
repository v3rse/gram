//! The signing scripts, with throwaway keys in scratch directories. No real
//! key exists here. Nothing under `data/` is read or written.

#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "signing-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts")
        .join(name)
}

fn text(output: &Output) -> String {
    format!(
        "status {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A throwaway ed25519 key. Returns its PEM text and its PEM public key.
fn fixture_key(dir: &Path, name: &str) -> (String, PathBuf) {
    let key = dir.join(format!("{name}.pem"));
    assert!(
        Command::new("openssl")
            .args(["genpkey", "-algorithm", "Ed25519", "-out"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let public = dir.join(format!("{name}.pub"));
    assert!(
        Command::new("openssl")
            .args(["pkey", "-in"])
            .arg(&key)
            .args(["-pubout", "-out"])
            .arg(&public)
            .status()
            .unwrap()
            .success()
    );
    let pem = fs::read_to_string(&key).unwrap();
    fs::remove_file(&key).unwrap();
    (pem, public)
}

fn archive_with_target(dir: &Path, version: &str, target: Option<&str>) -> PathBuf {
    let tree = dir.join("pack").join(format!("gram-{version}"));
    let _ = fs::remove_dir_all(dir.join("pack"));
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("VERSION"), format!("{version}\n")).unwrap();
    if let Some(target) = target {
        fs::write(tree.join("TARGET"), format!("{target}\n")).unwrap();
    }
    fs::write(tree.join("payload"), b"fixture\n").unwrap();
    let path = dir.join(format!("gram-{version}.tar.gz"));
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&path)
            .arg("-C")
            .arg(dir.join("pack"))
            .arg(format!("gram-{version}"))
            .status()
            .unwrap()
            .success()
    );
    path
}

fn archive(dir: &Path, version: &str) -> PathBuf {
    archive_with_target(dir, version, Some("x86_64-unknown-linux-gnu"))
}

fn openssl_verifies(public: &Path, message: &Path, signature: &Path) -> bool {
    Command::new("openssl")
        .args(["pkeyutl", "-verify", "-pubin", "-inkey"])
        .arg(public)
        .args(["-rawin", "-in"])
        .arg(message)
        .arg("-sigfile")
        .arg(signature)
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn the_signer_writes_a_manifest_and_a_signature_and_never_the_key() {
    let dir = scratch("sign");
    let (pem, public) = fixture_key(&dir, "release");
    let bundle = archive(&dir, "0.7.1");
    let sha = String::from_utf8(
        Command::new("sha256sum")
            .arg(&bundle)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let sha = sha.split_whitespace().next().unwrap();

    // `sh -x` would print every expanded line. The signer turns tracing off before it reads the key.
    let output = Command::new("sh")
        .arg("-x")
        .arg(script("sign-release.sh"))
        .arg(&bundle)
        .env("GRAM_SIGNING_KEY", &pem)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output));
    let body = pem
        .lines()
        .find(|line| !line.starts_with('-'))
        .unwrap()
        .to_owned();
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(&body),
        "tracing printed the private key"
    );

    let manifest = PathBuf::from(format!("{}.manifest", bundle.display()));
    let signature = PathBuf::from(format!("{}.manifest.sig", bundle.display()));
    assert_eq!(
        fs::read_to_string(&manifest).unwrap(),
        format!("gram-release-v2\n0.7.1\nx86_64-unknown-linux-gnu\n{sha}\n")
    );
    assert_eq!(fs::read(&signature).unwrap().len(), 64);
    assert!(openssl_verifies(&public, &manifest, &signature));
    fs::write(
        &manifest,
        "gram-release-v2\n9.9.9\nx86_64-unknown-linux-gnu\nabc\n",
    )
    .unwrap();
    assert!(!openssl_verifies(&public, &manifest, &signature));

    for entry in fs::read_dir(&dir).unwrap().flatten() {
        let content = fs::read_to_string(entry.path()).unwrap_or_default();
        assert!(
            !content.contains("PRIVATE KEY"),
            "the signer left the private key in {:?}",
            entry.path()
        );
    }
}

#[test]
fn the_signer_refuses_an_archive_without_a_valid_target() {
    for (name, target) in [
        ("missing", None),
        ("empty", Some("")),
        ("uppercase", Some("X86_64-UNKNOWN-LINUX-GNU")),
        ("traversal", Some("../evil")),
    ] {
        let dir = scratch(&format!("bad-target-{name}"));
        let (pem, _) = fixture_key(&dir, "release");
        let bundle = archive_with_target(&dir, "0.7.1", target);
        let output = Command::new("sh")
            .arg(script("sign-release.sh"))
            .arg(&bundle)
            .env("GRAM_SIGNING_KEY", &pem)
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "target {target:?} must be refused: {}",
            text(&output)
        );
        assert!(!PathBuf::from(format!("{}.manifest", bundle.display())).exists());
        assert!(!PathBuf::from(format!("{}.manifest.sig", bundle.display())).exists());
    }
}

#[test]
fn the_signer_without_a_key_signs_nothing() {
    let dir = scratch("nokey");
    let bundle = archive(&dir, "0.7.1");
    let output = Command::new("sh")
        .arg(script("sign-release.sh"))
        .arg(&bundle)
        .env_remove("GRAM_SIGNING_KEY")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output));
    assert!(!PathBuf::from(format!("{}.manifest", bundle.display())).exists());
    assert!(!PathBuf::from(format!("{}.manifest.sig", bundle.display())).exists());
}

/// A bundle whose `gram` is a stand-in that checks `verify-signature` with `public`.
fn bundle_with_stub_gram(dir: &Path, public: &Path) -> PathBuf {
    let tree = dir.join("stub-pack/gram-0.7.1");
    fs::create_dir_all(&tree).unwrap();
    let stub = tree.join("gram");
    fs::write(
        &stub,
        format!(
            "#!/bin/sh\n[ \"$1\" = verify-signature ] || exit 2\nopenssl pkeyutl -verify -pubin -inkey {} -rawin -in \"$2\" -sigfile \"$3\" >/dev/null 2>&1\n",
            public.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let bundle = dir.join("stub.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&bundle)
            .arg("-C")
            .arg(dir.join("stub-pack"))
            .arg("gram-0.7.1")
            .status()
            .unwrap()
            .success()
    );
    bundle
}

fn sign_step(dir: &Path, pem: &str) -> Output {
    Command::new("sh")
        .arg(script("check-signing-key.sh"))
        .arg("sign")
        .arg(dir.join("check"))
        .env("GRAM_SIGNING_KEY", pem)
        .output()
        .unwrap()
}

fn verify_step(dir: &Path, bundle: &Path) -> Output {
    Command::new("sh")
        .arg(script("check-signing-key.sh"))
        .arg("verify")
        .arg(bundle)
        .arg(dir.join("check"))
        .env_remove("GRAM_SIGNING_KEY")
        .output()
        .unwrap()
}

#[test]
fn the_key_check_passes_only_when_the_packaged_binary_holds_the_signing_key() {
    let dir = scratch("keycheck");
    let (pem, public) = fixture_key(&dir, "release");
    let (_, other_public) = fixture_key(&dir, "other");

    let output = sign_step(&dir, &pem);
    assert!(output.status.success(), "{}", text(&output));
    assert!(
        fs::read_to_string(dir.join("check/message"))
            .unwrap()
            .starts_with("gram-key-check\n"),
        "the fixture is not a release manifest"
    );
    for entry in fs::read_dir(dir.join("check")).unwrap().flatten() {
        let content = fs::read_to_string(entry.path()).unwrap_or_default();
        assert!(!content.contains("PRIVATE KEY"));
    }

    let matching = bundle_with_stub_gram(&dir, &public);
    let output = verify_step(&dir, &matching);
    assert!(output.status.success(), "{}", text(&output));

    let other_dir = scratch("keycheck-other");
    let wrong = bundle_with_stub_gram(&other_dir, &other_public);
    let output = verify_step(&dir, &wrong);
    assert!(
        !output.status.success(),
        "a binary built with another key must not pass: {}",
        text(&output)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("Refusing to sign"));

    let output = Command::new("sh")
        .arg(script("check-signing-key.sh"))
        .arg("sign")
        .arg(dir.join("nokey"))
        .env_remove("GRAM_SIGNING_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[test]
fn a_key_check_signed_with_a_key_gram_does_not_hold_fails() {
    // The fixture key is never the compiled-in release key. With no key compiled in
    // (the placeholder), gram says so; with the real key, the signature does not match.
    // The old shell check passed when a PEM had a comment above it. This one asks the binary.
    let dir = scratch("keycheck-real");
    let (pem, _) = fixture_key(&dir, "release");
    let output = sign_step(&dir, &pem);
    assert!(output.status.success(), "{}", text(&output));
    let tree = dir.join("real-pack/gram-0.7.1");
    fs::create_dir_all(&tree).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_gram"), tree.join("gram")).unwrap();
    let bundle = dir.join("real.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&bundle)
            .arg("-C")
            .arg(dir.join("real-pack"))
            .arg("gram-0.7.1")
            .status()
            .unwrap()
            .success()
    );
    let output = verify_step(&dir, &bundle);
    assert!(!output.status.success(), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let expected = if gram::updates::public_key().is_some() {
        "does not match the release key"
    } else {
        "No release key"
    };
    assert!(stderr.contains(expected), "{stderr}");
}
