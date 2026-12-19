//! The release client talks only to a loopback stub. The real GitHub host is not contacted.

use std::{
    fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command, sync::Arc, time::Duration,
};

use gram::updates::{
    CURRENT_TARGET, PACKAGE_MANAGED_MARKER, ReleaseClient, addon_mismatch, bundle_suffix,
    public_key, self_update_allowed,
};
use gram_core::{ReleaseError, UpdateFeed, manifest_bytes, verify_manifest};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Mutex,
    time::timeout,
};

#[test]
fn the_compiled_release_key_is_the_one_the_build_parsed() {
    use gram::public_key::parse_public_key;

    let committed_key = parse_public_key(include_str!("../../../data/update-public-key"))
        .expect("data/update-public-key must contain the release public key");
    let expected_key =
        option_env!("GRAM_UPDATE_PUBLIC_KEY").map_or(Some(committed_key), parse_public_key);
    assert_eq!(public_key(), expected_key);
}

#[test]
fn the_build_reads_a_pem_key_with_comments_and_hex_with_comments() {
    use gram::public_key::parse_public_key;

    let raw = [7_u8; 32];
    let mut der = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    der.extend_from_slice(&raw);
    let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut body = String::new();
    for chunk in der.chunks(3) {
        let n = chunk
            .iter()
            .fold(0_u32, |n, byte| (n << 8) | u32::from(*byte))
            << (8 * (3 - chunk.len()));
        for index in 0..=chunk.len() {
            body.push(table[((n >> (18 - 6 * index)) & 63) as usize] as char);
        }
        body.push_str(&"=".repeat(3 - chunk.len()));
    }
    let pem = format!("-----BEGIN PUBLIC KEY-----\n{body}\n-----END PUBLIC KEY-----\n");
    assert_eq!(parse_public_key(&pem), Some(raw));
    assert_eq!(
        parse_public_key(&format!("# the release key\n{pem}")),
        Some(raw),
        "a comment above the PEM block is not part of the key"
    );
    assert_eq!(
        parse_public_key(&format!("{pem}\n# trailing note\n")),
        Some(raw)
    );
    let hex = "07".repeat(32);
    assert_eq!(parse_public_key(&format!("# note\n{hex}\n")), Some(raw));
    assert_eq!(parse_public_key("# only a comment\n"), None);
    assert_eq!(
        parse_public_key("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n"),
        None
    );
}

#[test]
fn the_signature_check_command_answers_for_the_key_it_is_given() {
    use ed25519_dalek::{Signer, SigningKey};
    use gram::updates::check_signature;

    let signing = SigningKey::from_bytes(&[9; 32]);
    let key = signing.verifying_key().to_bytes();
    let message = b"gram-key-check\nfixture\n";
    let signature = signing.sign(message).to_bytes();
    assert!(check_signature(Some(key), message, &signature).is_ok());
    assert!(check_signature(Some(key), b"other", &signature).is_err());
    assert!(
        check_signature(Some([1; 32]), message, &signature).is_err(),
        "a signature from another key does not match"
    );
    let missing = check_signature(None, message, &signature).unwrap_err();
    assert!(missing.contains("No release key"), "{missing}");
}

#[test]
fn an_add_on_version_mismatch_is_a_different_loaded_version() {
    assert!(addon_mismatch(Some("0.4.0"), "0.4.1"));
    assert!(!addon_mismatch(Some("0.4.1"), "0.4.1"));
    assert!(!addon_mismatch(None, "0.4.1"));
}

#[test]
fn a_non_loopback_release_url_is_refused_without_a_connection() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("updates-refuse");
    let _ = fs::create_dir_all(&dir);
    assert!(ReleaseClient::open("http://example.com/releases/latest", dir.clone()).is_none());
    assert!(
        ReleaseClient::open("http://127.0.0.1:9/releases/latest", dir.clone()).is_none(),
        "production checks do not follow HTTP, including loopback"
    );
    assert!(ReleaseClient::open_loopback("http://example.com/releases/latest", dir).is_none());
}

#[tokio::test]
async fn a_stub_release_server_offers_a_signed_manifest_and_streams_the_archive() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updates-stub-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let artifact = release_tar(&dir, "0.2.0");
    let bytes = fs::read(&artifact).unwrap();
    let sha = format!("{:x}", Sha256::digest(&bytes));
    let key = dir.join("key.pem");
    assert!(
        Command::new("openssl")
            .args(["genpkey", "-algorithm", "Ed25519", "-out"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let manifest = manifest_bytes("0.2.0", CURRENT_TARGET, &sha);
    let message = dir.join("manifest");
    fs::write(&message, &manifest).unwrap();
    let sig = dir.join("manifest.sig");
    assert!(
        Command::new("openssl")
            .args(["pkeyutl", "-sign", "-inkey"])
            .arg(&key)
            .args(["-rawin", "-in"])
            .arg(&message)
            .arg("-out")
            .arg(&sig)
            .status()
            .unwrap()
            .success()
    );
    let der = Command::new("openssl")
        .args(["pkey", "-in"])
        .arg(&key)
        .args(["-pubout", "-outform", "DER"])
        .output()
        .unwrap();
    assert!(der.status.success());
    let mut public = [0_u8; 32];
    public.copy_from_slice(&der.stdout[der.stdout.len() - 32..]);
    let _ = fs::remove_file(&key);

    let files: Files = Arc::new(Mutex::new(vec![
        ("/bundle".to_owned(), bytes.clone()),
        ("/bundle.manifest".to_owned(), manifest.clone()),
        ("/bundle.manifest.sig".to_owned(), fs::read(&sig).unwrap()),
    ]));
    let (url, port) = serve(files.clone()).await;
    let index = format!(
        r#"{{"tag_name":"v9.9.9","assets":[
            {{"name":"gram-0.2.0-{CURRENT_TARGET}.tar.gz","browser_download_url":"http://127.0.0.1:{port}/bundle"}},
            {{"name":"gram-0.2.0-{CURRENT_TARGET}.tar.gz.manifest","browser_download_url":"http://127.0.0.1:{port}/bundle.manifest"}},
            {{"name":"gram-0.2.0-{CURRENT_TARGET}.tar.gz.manifest.sig","browser_download_url":"http://127.0.0.1:{port}/bundle.manifest.sig"}}
        ]}}"#
    );
    files
        .lock()
        .await
        .insert(0, ("/releases/latest".into(), index.into_bytes()));

    let download = dir.join("download");
    fs::create_dir_all(&download).unwrap();
    fs::write(download.join("release-left-behind"), b"old").unwrap();
    fs::write(download.join("unrelated"), b"keep").unwrap();
    let client = ReleaseClient::open_loopback(url, download.clone()).unwrap();
    assert!(
        !download.join("release-left-behind").exists(),
        "a download from an earlier run is removed when the client opens"
    );
    assert!(download.join("unrelated").exists());

    let release = client.latest().await.expect("the stub release");
    let verified = verify_manifest(
        &public,
        CURRENT_TARGET,
        &release.manifest,
        &release.signature,
    )
    .expect("the stub signature");
    assert_eq!(verified.version, "0.2.0");
    assert_eq!(verified.target, CURRENT_TARGET);
    assert_eq!(verified.sha256_hex, sha);
    assert_eq!(
        verify_manifest(
            &public,
            // A target gram is never built for, so it differs from CURRENT_TARGET everywhere.
            "riscv64gc-unknown-linux-gnu",
            &release.manifest,
            &release.signature
        ),
        Err(ReleaseError::WrongTarget)
    );
    assert!(
        fs::read_dir(&download)
            .unwrap()
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().starts_with("release-")),
        "checking the manifest downloads no archive"
    );

    let first = client
        .download(&release.archive, &verified.sha256_hex)
        .await
        .expect("the archive matches the manifest");
    assert_eq!(fs::read(&first).unwrap(), bytes);
    let mode = fs::metadata(&first).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o400, "the download is read-only to its owner");
    let dir_mode = fs::metadata(&download).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    let second = client
        .download(&release.archive, &verified.sha256_hex)
        .await
        .unwrap();
    assert_ne!(first, second, "a download does not reuse one path");

    assert!(
        client
            .download(&release.archive, &"0".repeat(64))
            .await
            .is_none(),
        "bytes that are not the signed digest are refused"
    );
    let left: Vec<_> = fs::read_dir(&download)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("release-")
        })
        .collect();
    assert_eq!(left.len(), 2, "a refused download leaves nothing: {left:?}");

    client.discard(&first);
    assert!(!first.exists());
    assert!(second.exists());
    client.discard(&download.join("unrelated"));
    assert!(
        download.join("unrelated").exists(),
        "discard removes only this client's downloads"
    );
    client.discard(&dir.join("gram-0.2.0.tar.gz"));
    assert!(dir.join("gram-0.2.0.tar.gz").exists());

    files
        .lock()
        .await
        .retain(|(path, _)| path != "/bundle.manifest.sig");
    assert!(
        client.latest().await.is_none(),
        "a release without its signature is not announced"
    );
}

#[tokio::test]
async fn an_archive_past_the_byte_limit_is_cut_off_and_removed() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updates-archive-limit-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let big = vec![b'x'; 4096];
    let sha = format!("{:x}", Sha256::digest(&big));
    let files: Files = Arc::new(Mutex::new(vec![("/big".to_owned(), big)]));
    let (base, port) = serve(files).await;
    let client = ReleaseClient::open_loopback_bounded(
        base,
        dir.clone(),
        1024,
        Duration::from_secs(2),
        1024,
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(
        client
            .download(&format!("http://127.0.0.1:{port}/big"), &sha)
            .await
            .is_none()
    );
    let leftovers = fs::read_dir(&dir).unwrap().flatten().count();
    assert_eq!(leftovers, 0, "an oversize download leaves no file");
}

fn release_tar(dir: &std::path::Path, version: &str) -> PathBuf {
    let pack = dir.join(format!("pack-{version}"));
    let tree = pack.join(format!("gram-{version}"));
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("VERSION"), format!("{version}\n")).unwrap();
    fs::write(tree.join("payload"), b"stub release bytes\n").unwrap();
    let archive = dir.join(format!("gram-{version}.tar.gz"));
    let status = Command::new("tar")
        .args(["-czf"])
        .arg(&archive)
        .arg("-C")
        .arg(&pack)
        .arg(format!("gram-{version}"))
        .status()
        .unwrap();
    assert!(status.success(), "tar");
    archive
}

type Files = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn serve(files: Files) -> (String, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok(accepted) = timeout(Duration::from_secs(5), listener.accept()).await else {
                break;
            };
            let Ok((mut socket, _)) = accepted else { break };
            let files = files.clone();
            tokio::spawn(async move {
                let mut buf = vec![0_u8; 2048];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                let request = String::from_utf8_lossy(&buf[..n]);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let body = files
                    .lock()
                    .await
                    .iter()
                    .find(|(name, _)| name == path)
                    .map(|(_, body)| body.clone());
                let Some(body) = body else {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}/releases/latest"), port)
}

async fn reply_once(response: &'static [u8], pause: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let Ok(Ok((mut socket, _))) = timeout(Duration::from_secs(5), listener.accept()).await
        else {
            return;
        };
        let mut buf = vec![0_u8; 1024];
        let _ = socket.read(&mut buf).await;
        if !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        let _ = socket.write_all(response).await;
    });
    format!("http://127.0.0.1:{port}/releases/latest")
}

#[tokio::test]
async fn a_release_hop_must_succeed_stay_small_and_finish_in_time() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updates-limits-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let redirect = reply_once(
        b"HTTP/1.1 302 Found\r\nLocation: http://example.com/bundle\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        Duration::ZERO,
    )
    .await;
    let client = ReleaseClient::open_loopback(&redirect, dir.join("redirect")).unwrap();
    assert!(
        client.latest().await.is_none(),
        "an HTTP redirect is refused"
    );

    let failure = reply_once(
        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno",
        Duration::ZERO,
    )
    .await;
    let client = ReleaseClient::open_loopback(&failure, dir.join("status")).unwrap();
    assert!(
        client.latest().await.is_none(),
        "a failed status is refused"
    );

    let bulky = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: 80\r\nConnection: close\r\n\r\n{}",
        "x".repeat(80)
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = bulky.into_bytes();
    tokio::spawn(async move {
        let Ok(Ok((mut socket, _))) = timeout(Duration::from_secs(5), listener.accept()).await
        else {
            return;
        };
        let mut buf = vec![0_u8; 1024];
        let _ = socket.read(&mut buf).await;
        let _ = socket.write_all(&body).await;
    });
    let client = ReleaseClient::open_loopback_bounded(
        format!("http://127.0.0.1:{port}/releases/latest"),
        dir.join("bytes"),
        32,
        Duration::from_secs(2),
        32,
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(
        client.latest().await.is_none(),
        "a response past the byte limit is refused"
    );

    let slow = reply_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        Duration::from_millis(400),
    )
    .await;
    let client = ReleaseClient::open_loopback_bounded(
        slow,
        dir.join("time"),
        1024,
        Duration::from_millis(100),
        1024,
        Duration::from_millis(100),
    )
    .unwrap();
    assert!(
        client.latest().await.is_none(),
        "a response past the time limit is refused"
    );
}

#[tokio::test]
async fn release_client_selects_the_bundle_for_its_target_from_multi_platform_assets() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updates-targets-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    assert!(bundle_suffix(CURRENT_TARGET).is_some());
    assert!(bundle_suffix("").is_none());
    assert!(bundle_suffix("../evil").is_none());
    assert!(bundle_suffix("X86_64-UNKNOWN-LINUX-GNU").is_none());
    assert!(
        ReleaseClient::open_loopback_for_target(
            "http://127.0.0.1:9/releases/latest",
            dir.join("bad-target"),
            "../evil",
        )
        .is_none()
    );

    let linux_x64_sha = "11".repeat(32);
    let linux_arm64_sha = "22".repeat(32);
    let linux_x64_manifest = manifest_bytes("0.3.0", "x86_64-unknown-linux-gnu", &linux_x64_sha);
    let linux_arm64_manifest =
        manifest_bytes("0.3.0", "aarch64-unknown-linux-gnu", &linux_arm64_sha);
    let sig = vec![0xaa; 64];

    let files: Files = Arc::new(Mutex::new(vec![
        ("/x64.manifest".to_owned(), linux_x64_manifest.clone()),
        ("/x64.manifest.sig".to_owned(), sig.clone()),
        ("/arm64.manifest".to_owned(), linux_arm64_manifest.clone()),
        ("/arm64.manifest.sig".to_owned(), sig),
    ]));
    let (url, port) = serve(files.clone()).await;
    let index = format!(
        r#"{{"tag_name":"v0.3.0","assets":[
            {{"name":"gram-0.3.0-x86_64-unknown-linux-gnu.tar.gz","browser_download_url":"http://127.0.0.1:{port}/x64.tar.gz"}},
            {{"name":"gram-0.3.0-x86_64-unknown-linux-gnu.tar.gz.manifest","browser_download_url":"http://127.0.0.1:{port}/x64.manifest"}},
            {{"name":"gram-0.3.0-x86_64-unknown-linux-gnu.tar.gz.manifest.sig","browser_download_url":"http://127.0.0.1:{port}/x64.manifest.sig"}},
            {{"name":"gram-0.3.0-aarch64-unknown-linux-gnu.tar.gz","browser_download_url":"http://127.0.0.1:{port}/arm64.tar.gz"}},
            {{"name":"gram-0.3.0-aarch64-unknown-linux-gnu.tar.gz.manifest","browser_download_url":"http://127.0.0.1:{port}/arm64.manifest"}},
            {{"name":"gram-0.3.0-aarch64-unknown-linux-gnu.tar.gz.manifest.sig","browser_download_url":"http://127.0.0.1:{port}/arm64.manifest.sig"}}
        ]}}"#
    );
    files
        .lock()
        .await
        .insert(0, ("/releases/latest".into(), index.into_bytes()));

    let x64_client =
        ReleaseClient::open_loopback_for_target(&url, dir.join("x64"), "x86_64-unknown-linux-gnu")
            .unwrap();
    let x64_release = x64_client.latest().await.unwrap();
    assert_eq!(x64_release.manifest, linux_x64_manifest);
    assert!(x64_release.archive.ends_with("/x64.tar.gz"));

    let arm64_client = ReleaseClient::open_loopback_for_target(
        &url,
        dir.join("arm64"),
        "aarch64-unknown-linux-gnu",
    )
    .unwrap();
    let arm64_release = arm64_client.latest().await.unwrap();
    assert_eq!(arm64_release.manifest, linux_arm64_manifest);
    assert!(arm64_release.archive.ends_with("/arm64.tar.gz"));

    let macos_client =
        ReleaseClient::open_loopback_for_target(&url, dir.join("macos"), "aarch64-apple-darwin")
            .unwrap();
    assert!(
        macos_client.latest().await.is_none(),
        "a release without an asset for this target must not fall back to another target"
    );
}

#[test]
fn a_recorded_check_is_not_due_again_until_a_day_has_passed() {
    use std::time::{Duration, SystemTime};

    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updates-schedule-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("last-check");
    let earlier = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mono = std::time::Instant::now();
    gram::updates::record_check(&path, earlier).unwrap();
    let restored = gram::updates::restored_check(&path, earlier + Duration::from_secs(60), mono);
    let restored = restored.expect("a check from this hour is still in the interval");
    assert!(mono.saturating_duration_since(restored) <= Duration::from_secs(61));
    assert!(
        gram::updates::restored_check(&path, earlier + Duration::from_secs(24 * 60 * 60), mono)
            .is_none()
    );
    assert!(gram::updates::restored_check(&dir.join("missing"), earlier, mono).is_none());
}

#[test]
fn self_update_is_disabled_when_package_managed_marker_sits_beside_binary() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updates-pkg-managed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let user_dir = dir.join("user");
    let sys_dir = dir.join("sys");
    fs::create_dir_all(&user_dir).unwrap();
    fs::create_dir_all(&sys_dir).unwrap();
    let user_bin = user_dir.join("gram");
    let sys_bin = sys_dir.join("gram");
    fs::write(&user_bin, b"bin").unwrap();
    fs::write(&sys_bin, b"bin").unwrap();
    fs::write(sys_dir.join(PACKAGE_MANAGED_MARKER), b"pacman\n").unwrap();

    assert!(self_update_allowed(Some(&user_bin)));
    assert!(
        !self_update_allowed(Some(&sys_bin)),
        "package-managed install must disable the in-app self-updater"
    );
}

#[test]
fn gram_target_prints_the_compiled_build_target() {
    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .arg("target")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        CURRENT_TARGET
    );
}
