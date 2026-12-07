//! Update checks at the core seam: signature, offer, click, and the daily toggle.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ed25519_dalek::{Signer, SigningKey};
use std::future::Future;
use std::pin::Pin;

use futures::{FutureExt, future::BoxFuture};
use gram_core::{
    AnnouncedRelease, Chord, Clock, Command, Config, Core, ReleaseError, Trigger, UpdateFeed,
    UpdateReport, file_sha256, manifest_bytes,
    platform::PlatformError,
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
    verify_manifest,
};
use sha2::{Digest, Sha256};

const SECRET: [u8; 32] = [7; 32];
const TARGET: &str = "x86_64-unknown-linux-gnu";
const OTHER_TARGET: &str = "aarch64-apple-darwin";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn public_key() -> [u8; 32] {
    SigningKey::from_bytes(&SECRET).verifying_key().to_bytes()
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("updates-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A release archive with a payload that differs by version. Returns the file and its SHA-256.
fn archive(dir: &Path, version: &str) -> (PathBuf, String) {
    let path = dir.join(format!("gram-{version}.tar.gz"));
    let bytes = format!("archive for {version}\n").into_bytes();
    fs::write(&path, &bytes).unwrap();
    (path, format!("{:x}", Sha256::digest(&bytes)))
}

fn sign(manifest: &[u8]) -> Vec<u8> {
    SigningKey::from_bytes(&SECRET)
        .sign(manifest)
        .to_bytes()
        .to_vec()
}

/// A signed manifest for `version`, `target`, and `sha`, pointing at `archive` on the feed.
fn announce_for(version: &str, target: &str, sha: &str, archive: &Path) -> AnnouncedRelease {
    let manifest = manifest_bytes(version, target, sha);
    AnnouncedRelease {
        signature: sign(&manifest),
        manifest,
        archive: archive.display().to_string(),
    }
}

/// A signed manifest for `version` and `sha` on the default test target.
fn announce(version: &str, sha: &str, archive: &Path) -> AnnouncedRelease {
    announce_for(version, TARGET, sha, archive)
}

/// The stub plays the daemon's feed: it hands out the announcement, and its
/// download keeps the contract the real client has (the digest must match).
#[derive(Clone)]
struct Feed {
    release: Arc<Mutex<Option<AnnouncedRelease>>>,
    checks: Arc<AtomicUsize>,
    downloads: Arc<AtomicUsize>,
    discarded: Arc<Mutex<Vec<PathBuf>>>,
}

impl Feed {
    fn new(release: Option<AnnouncedRelease>) -> Self {
        Self {
            release: Arc::new(Mutex::new(release)),
            checks: Arc::new(AtomicUsize::new(0)),
            downloads: Arc::new(AtomicUsize::new(0)),
            discarded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn checks(&self) -> usize {
        self.checks.load(Ordering::SeqCst)
    }

    fn downloads(&self) -> usize {
        self.downloads.load(Ordering::SeqCst)
    }

    fn discarded(&self) -> Vec<PathBuf> {
        self.discarded.lock().unwrap().clone()
    }

    fn set(&self, release: Option<AnnouncedRelease>) {
        *self.release.lock().unwrap() = release;
    }
}

impl UpdateFeed for Feed {
    fn latest(&self) -> BoxFuture<'static, Option<AnnouncedRelease>> {
        let release = self.release.clone();
        let checks = self.checks.clone();
        async move {
            checks.fetch_add(1, Ordering::SeqCst);
            release.lock().unwrap().clone()
        }
        .boxed()
    }

    fn download(&self, archive: &str, sha256_hex: &str) -> BoxFuture<'static, Option<PathBuf>> {
        self.downloads.fetch_add(1, Ordering::SeqCst);
        let path = PathBuf::from(archive);
        let sha = sha256_hex.to_owned();
        async move { (file_sha256(&path).ok()? == sha).then_some(path) }.boxed()
    }

    fn discard(&self, artifact: &Path) {
        self.discarded.lock().unwrap().push(artifact.to_owned());
    }
}

struct Rig {
    adapter: FakePlatformAdapter,
    clock: FakeClock,
    feed: Feed,
    reports: Arc<Mutex<Vec<UpdateReport>>>,
    commands: futures::channel::mpsc::UnboundedSender<Command>,
}

fn open(
    release: Option<AnnouncedRelease>,
) -> (
    Rig,
    Core<FakePlatformAdapter, FakeCorrector, FakeClock>,
    futures::channel::mpsc::UnboundedReceiver<Command>,
) {
    open_as("0.1.0", release, false)
}

fn open_as(
    current: &str,
    release: Option<AnnouncedRelease>,
    checked_just_now: bool,
) -> (
    Rig,
    Core<FakePlatformAdapter, FakeCorrector, FakeClock>,
    futures::channel::mpsc::UnboundedReceiver<Command>,
) {
    let adapter = FakePlatformAdapter::new(FakeField::new(""));
    let clock = FakeClock::default();
    let restored = checked_just_now.then(|| clock.now());
    let feed = Feed::new(release);
    let reports = Arc::new(Mutex::new(Vec::new()));
    let mut core = Core::new(adapter.clone(), FakeCorrector::new([]), clock.clone())
        .with_updates(current, TARGET, public_key(), feed.clone())
        .restore_update_check(restored);
    let heard = reports.clone();
    core.on_update(move |report| heard.lock().unwrap().push(report));
    let (commands, inbox) = futures::channel::mpsc::unbounded();
    (
        Rig {
            adapter,
            clock,
            feed,
            reports,
            commands,
        },
        core,
        inbox,
    )
}

fn step(run: &mut Pin<&mut impl Future<Output = ()>>) {
    assert!(run.as_mut().now_or_never().is_none());
}

fn available(version: &str, sha: &str) -> UpdateReport {
    UpdateReport::Available {
        version: version.into(),
        sha256_hex: sha.into(),
    }
}

fn click(rig: &Rig, version: &str, sha: &str) {
    rig.commands
        .unbounded_send(Command::InstallUpdate {
            version: version.into(),
            sha256_hex: sha.into(),
        })
        .unwrap();
}

#[test]
fn a_bad_signature_is_rejected_before_anything_is_downloaded() {
    let dir = scratch("signature");
    let (path, sha) = archive(&dir, "0.2.0");
    let mut bad = announce("0.2.0", &sha, &path);
    bad.signature[0] ^= 0xff;

    let (rig, mut core, inbox) = open(Some(bad));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [UpdateReport::Rejected]);
    assert_eq!(
        rig.feed.downloads(),
        0,
        "an unverified manifest fetches nothing"
    );
    click(&rig, "0.2.0", &sha);
    step(&mut run);
    assert!(
        rig.adapter.installed_update().is_none(),
        "a rejected build is not installed, even after a click"
    );

    let (rig, mut core, inbox) = open(Some(announce("0.2.0", &sha, &path)));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [available("0.2.0", &sha)]);
    assert!(
        rig.adapter.installed_update().is_none(),
        "a good build is offered and stays uninstalled"
    );
}

#[test]
fn a_download_that_does_not_match_the_manifest_is_never_offered() {
    let dir = scratch("tampered");
    let (path, sha) = archive(&dir, "0.2.0");
    let mut tampered = fs::read(&path).unwrap();
    tampered[0] ^= 0xff;
    fs::write(&path, tampered).unwrap();

    let (rig, mut core, inbox) = open(Some(announce("0.2.0", &sha, &path)));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [UpdateReport::None]);
    click(&rig, "0.2.0", &sha);
    step(&mut run);
    assert!(rig.adapter.installed_update().is_none());
}

#[test]
fn an_update_is_not_installed_without_a_click_and_the_daily_check_respects_the_toggle() {
    let dir = scratch("daily");
    let (path, sha) = archive(&dir, "0.2.0");
    let (rig, mut core, inbox) = open(Some(announce("0.2.0", &sha, &path)));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(rig.feed.checks(), 1);
    assert!(rig.adapter.installed_update().is_none());

    rig.clock.advance(DAY - Duration::from_secs(60));
    step(&mut run);
    assert_eq!(rig.feed.checks(), 1, "a check waits a day");

    rig.clock.advance(Duration::from_secs(60));
    step(&mut run);
    assert_eq!(rig.feed.checks(), 2);
    assert!(rig.adapter.installed_update().is_none());
    assert_eq!(
        rig.feed.downloads(),
        1,
        "the same signed build is not downloaded twice"
    );

    click(&rig, "0.2.0", &sha);
    step(&mut run);
    let installed = rig.adapter.installed_update().expect("click installs");
    assert_eq!(installed.version, "0.2.0");
    assert_eq!(installed.sha256_hex, sha);
    assert_eq!(
        rig.feed.discarded(),
        [path],
        "an installed download is removed"
    );

    let off = Config {
        update_check: false,
        ..Config::default()
    };
    rig.commands
        .unbounded_send(Command::ConfigChanged(off.clone()))
        .unwrap();
    step(&mut run);
    let on = Config {
        update_check: true,
        ..Config::default()
    };
    rig.commands
        .unbounded_send(Command::ConfigChanged(on.clone()))
        .unwrap();
    step(&mut run);
    assert_eq!(
        rig.feed.checks(),
        2,
        "turning the toggle back on keeps the daily interval"
    );

    rig.commands
        .unbounded_send(Command::ConfigChanged(off))
        .unwrap();
    step(&mut run);
    rig.clock.advance(DAY * 2);
    step(&mut run);
    assert_eq!(rig.feed.checks(), 2, "the toggle stops the daily check");

    rig.commands
        .unbounded_send(Command::ConfigChanged(on))
        .unwrap();
    step(&mut run);
    assert_eq!(
        rig.feed.checks(),
        3,
        "a day after the last check looks again"
    );
}

#[test]
fn the_version_comes_from_the_signed_manifest_and_nothing_else() {
    let dir = scratch("tag");
    let (old, old_sha) = archive(&dir, "0.1.0");

    // An old build re-announced under a newer tag is the same old signed build.
    let (rig, mut core, inbox) = open(Some(announce("0.1.0", &old_sha, &old)));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [UpdateReport::None]);
    assert_eq!(rig.feed.downloads(), 0, "an old build is not downloaded");

    // The signature covers the manifest bytes. Editing the version breaks it.
    let mut relabelled = announce("0.1.0", &old_sha, &old);
    relabelled.manifest = manifest_bytes("9.9.9", TARGET, &old_sha);
    let (rig, mut core, inbox) = open(Some(relabelled));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [UpdateReport::Rejected]);
}

#[test]
fn a_manifest_for_another_platform_is_rejected_before_anything_is_downloaded() {
    let dir = scratch("wrong-target");
    let (path, sha) = archive(&dir, "0.2.0");
    let other_platform = announce_for("0.2.0", OTHER_TARGET, &sha, &path);

    assert_eq!(
        verify_manifest(
            &public_key(),
            TARGET,
            &other_platform.manifest,
            &other_platform.signature,
        ),
        Err(ReleaseError::WrongTarget)
    );

    let (rig, mut core, inbox) = open(Some(other_platform));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [UpdateReport::Rejected]);
    assert_eq!(
        rig.feed.downloads(),
        0,
        "a manifest for another platform fetches nothing"
    );

    // Editing the target line in a validly signed manifest breaks the signature.
    let mut relabelled = announce_for("0.2.0", OTHER_TARGET, &sha, &path);
    relabelled.manifest = manifest_bytes("0.2.0", TARGET, &sha);
    assert_eq!(
        verify_manifest(
            &public_key(),
            TARGET,
            &relabelled.manifest,
            &relabelled.signature,
        ),
        Err(ReleaseError::BadSignature)
    );
    let (rig, mut core, inbox) = open(Some(relabelled));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [UpdateReport::Rejected]);
    assert_eq!(rig.feed.downloads(), 0);
}

#[test]
fn an_old_v1_manifest_is_refused_even_when_validly_signed() {
    let dir = scratch("old-v1");
    let (path, sha) = archive(&dir, "0.2.0");
    let v1_manifest = format!("gram-release-v1\n0.2.0\n{sha}\n").into_bytes();
    let v1_release = AnnouncedRelease {
        signature: sign(&v1_manifest),
        manifest: v1_manifest.clone(),
        archive: path.display().to_string(),
    };

    assert_eq!(
        verify_manifest(&public_key(), TARGET, &v1_manifest, &v1_release.signature),
        Err(ReleaseError::BadManifest)
    );

    let (rig, mut core, inbox) = open(Some(v1_release));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [UpdateReport::Rejected]);
    assert_eq!(
        rig.feed.downloads(),
        0,
        "an old v1 manifest without a target is refused without downloading"
    );
}

#[test]
fn signature_is_checked_before_manifest_parsing_or_target_check() {
    let sha = "ab".repeat(32);
    let wrong_target = manifest_bytes("0.2.0", OTHER_TARGET, &sha);
    let v1_manifest = format!("gram-release-v1\n0.2.0\n{sha}\n").into_bytes();
    let bad_sig = vec![0_u8; 64];

    assert_eq!(
        verify_manifest(&public_key(), TARGET, &wrong_target, &bad_sig),
        Err(ReleaseError::BadSignature)
    );
    assert_eq!(
        verify_manifest(&public_key(), TARGET, &v1_manifest, &bad_sig),
        Err(ReleaseError::BadSignature)
    );
    assert_eq!(
        verify_manifest(&public_key(), TARGET, b"garbage", &[1, 2, 3]),
        Err(ReleaseError::Unsigned)
    );

    // Fail closed if expected_target is empty or malformed.
    let valid = manifest_bytes("0.2.0", TARGET, &sha);
    let sig = sign(&valid);
    assert_eq!(
        verify_manifest(&public_key(), "", &valid, &sig),
        Err(ReleaseError::WrongTarget)
    );
    assert_eq!(
        verify_manifest(&public_key(), "../evil", &valid, &sig),
        Err(ReleaseError::WrongTarget)
    );
}

#[test]
fn downgrade_manifests_for_the_matching_target_are_not_offered() {
    let dir = scratch("downgrade");
    for candidate in ["0.0.9", "0.1.0", "0.1.0-rc1"] {
        let (path, sha) = archive(&dir, candidate);
        let (rig, mut core, inbox) =
            open_as("0.1.0", Some(announce(candidate, &sha, &path)), false);
        let mut run = std::pin::pin!(core.run(inbox, |_| {}));
        step(&mut run);
        assert_eq!(
            *rig.reports.lock().unwrap(),
            [UpdateReport::None],
            "downgrade or equal version {candidate} must not be offered"
        );
        assert_eq!(rig.feed.downloads(), 0);
    }
}

#[test]
fn a_restart_does_not_reset_the_daily_interval() {
    let dir = scratch("restart");
    let (path, sha) = archive(&dir, "0.2.0");
    let (rig, mut core, inbox) = open_as("0.1.0", Some(announce("0.2.0", &sha, &path)), true);
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(
        rig.feed.checks(),
        0,
        "a check from this day is not repeated"
    );
    assert!(rig.reports.lock().unwrap().is_empty());

    rig.clock.advance(DAY);
    step(&mut run);
    assert_eq!(rig.feed.checks(), 1);
}

#[test]
fn a_click_installs_only_the_offer_it_was_made_on() {
    let dir = scratch("stale");
    let (first, first_sha) = archive(&dir, "0.2.0");
    let (second, second_sha) = archive(&dir, "0.3.0");
    let (rig, mut core, inbox) = open(Some(announce("0.2.0", &first_sha, &first)));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);

    // A refresh replaces the offer while Settings still shows the first one.
    rig.feed.set(Some(announce("0.3.0", &second_sha, &second)));
    rig.clock.advance(DAY);
    step(&mut run);
    assert_eq!(
        *rig.reports.lock().unwrap(),
        [
            available("0.2.0", &first_sha),
            available("0.3.0", &second_sha)
        ]
    );
    assert_eq!(rig.feed.discarded(), [first]);

    click(&rig, "0.2.0", &first_sha);
    step(&mut run);
    assert!(
        rig.adapter.installed_update().is_none(),
        "a click on the replaced offer installs nothing"
    );
    assert_eq!(
        rig.reports.lock().unwrap().last(),
        Some(&available("0.3.0", &second_sha)),
        "Settings is told what is offered now"
    );

    click(&rig, "0.3.0", &"0".repeat(64));
    step(&mut run);
    assert!(
        rig.adapter.installed_update().is_none(),
        "the digest has to match as well as the version"
    );

    click(&rig, "0.3.0", &second_sha);
    step(&mut run);
    assert_eq!(rig.adapter.installed_update().unwrap().version, "0.3.0");
}

#[test]
fn a_check_that_cannot_confirm_the_offer_withdraws_it() {
    let dir = scratch("withdraw");
    let (path, sha) = archive(&dir, "0.2.0");
    let (rig, mut core, inbox) = open(Some(announce("0.2.0", &sha, &path)));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    assert_eq!(*rig.reports.lock().unwrap(), [available("0.2.0", &sha)]);

    rig.feed.set(None);
    rig.clock.advance(DAY);
    step(&mut run);
    assert_eq!(
        rig.reports.lock().unwrap().last(),
        Some(&UpdateReport::None),
        "a failed refresh clears the offer Settings shows"
    );
    assert_eq!(rig.feed.discarded(), [path]);
    click(&rig, "0.2.0", &sha);
    step(&mut run);
    assert!(rig.adapter.installed_update().is_none());
}

#[test]
fn a_failed_install_keeps_the_offer_and_says_so() {
    let dir = scratch("failed-install");
    let (path, sha) = archive(&dir, "0.2.0");
    let (rig, mut core, inbox) = open(Some(announce("0.2.0", &sha, &path)));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let mut run = std::pin::pin!(core.run(inbox, move |state| {
        if let Some(label) = state.label() {
            record.lock().unwrap().push(label.into_owned());
        }
    }));
    step(&mut run);
    rig.adapter.fail_install(Some(PlatformError::Unavailable));
    click(&rig, "0.2.0", &sha);
    step(&mut run);
    assert!(rig.adapter.installed_update().is_none());
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["gram could not finish the update"]
    );
    assert!(
        rig.feed.discarded().is_empty(),
        "the download is kept for a retry"
    );

    rig.adapter.fail_install(None);
    click(&rig, "0.2.0", &sha);
    step(&mut run);
    assert_eq!(rig.adapter.installed_update().unwrap().version, "0.2.0");
}

#[test]
fn turning_the_check_off_withdraws_the_offer() {
    let dir = scratch("toggle-offer");
    let (path, sha) = archive(&dir, "0.2.0");
    let (rig, mut core, inbox) = open(Some(announce("0.2.0", &sha, &path)));
    let mut run = std::pin::pin!(core.run(inbox, |_| {}));
    step(&mut run);
    rig.commands
        .unbounded_send(Command::ConfigChanged(Config {
            update_check: false,
            ..Config::default()
        }))
        .unwrap();
    step(&mut run);
    assert_eq!(
        rig.reports.lock().unwrap().last(),
        Some(&UpdateReport::None)
    );
    assert_eq!(rig.feed.discarded(), [path]);
    click(&rig, "0.2.0", &sha);
    step(&mut run);
    assert!(rig.adapter.installed_update().is_none());
}

#[test]
fn a_mismatch_with_the_add_on_shows_the_update_notice() {
    let mut core = Core::new(
        FakePlatformAdapter::new(FakeField::new("")),
        FakeCorrector::new([]),
        FakeClock::default(),
    );
    let (commands, inbox) = futures::channel::mpsc::unbounded();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let mut run = std::pin::pin!(core.run(inbox, move |state| {
        if let Some(label) = state.label() {
            record.lock().unwrap().push(label.into_owned());
        }
    }));
    commands.unbounded_send(Command::ShowUpdateNotice).unwrap();
    step(&mut run);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["gram was updated. Press Super+. to finish"]
    );
}

#[test]
fn the_update_notice_names_the_configured_fix_key() {
    let mut core = Core::new(
        FakePlatformAdapter::new(FakeField::new("")),
        FakeCorrector::new([]),
        FakeClock::default(),
    );
    let (commands, inbox) = futures::channel::mpsc::unbounded();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let mut run = std::pin::pin!(core.run(inbox, move |state| {
        if let Some(label) = state.label() {
            record.lock().unwrap().push(label.into_owned());
        }
    }));
    let mut config = Config {
        update_check: false,
        ..Config::default()
    };
    config
        .hotkeys
        .set(Trigger::Fix, Chord::parse("Ctrl+Alt+F").unwrap());
    commands
        .unbounded_send(Command::ConfigChanged(config))
        .unwrap();
    commands.unbounded_send(Command::ShowUpdateNotice).unwrap();
    step(&mut run);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["gram was updated. Press Ctrl+Alt+F to finish"]
    );
}

#[test]
fn a_manifest_signed_by_openssl_verifies_and_only_the_canonical_form_is_accepted() {
    let dir = scratch("openssl");
    let key = dir.join("key.pem");
    let status = std::process::Command::new("openssl")
        .args(["genpkey", "-algorithm", "Ed25519", "-out"])
        .arg(&key)
        .status()
        .expect("openssl");
    assert!(status.success());
    let der = std::process::Command::new("openssl")
        .args(["pkey", "-in"])
        .arg(&key)
        .args(["-pubout", "-outform", "DER"])
        .output()
        .unwrap();
    assert!(
        der.status.success(),
        "{}",
        String::from_utf8_lossy(&der.stderr)
    );
    let raw = der.stdout;
    // SubjectPublicKeyInfo for Ed25519 ends with the 32-byte key.
    assert!(raw.len() >= 32, "{}", raw.len());
    let mut public = [0_u8; 32];
    public.copy_from_slice(&raw[raw.len() - 32..]);

    let sha = "ab".repeat(32);
    let sign_with_openssl = |text: &[u8]| {
        let message = dir.join("message");
        fs::write(&message, text).unwrap();
        let sig_path = dir.join("message.sig");
        let status = std::process::Command::new("openssl")
            .args(["pkeyutl", "-sign", "-inkey"])
            .arg(&key)
            .args(["-rawin", "-in"])
            .arg(&message)
            .arg("-out")
            .arg(&sig_path)
            .status()
            .unwrap();
        assert!(status.success());
        fs::read(&sig_path).unwrap()
    };
    let manifest = manifest_bytes("0.2.0", TARGET, &sha);
    assert_eq!(
        manifest,
        format!("gram-release-v2\n0.2.0\n{TARGET}\n{sha}\n").into_bytes()
    );
    let signature = sign_with_openssl(&manifest);
    assert_eq!(signature.len(), 64);
    let verified = verify_manifest(&public, TARGET, &manifest, &signature).unwrap();
    assert_eq!(verified.version, "0.2.0");
    assert_eq!(verified.target, TARGET);
    assert_eq!(verified.sha256_hex, sha);
    assert_eq!(
        verify_manifest(&public, OTHER_TARGET, &manifest, &signature),
        Err(ReleaseError::WrongTarget)
    );
    let mut bad = signature.clone();
    bad[1] ^= 0xff;
    assert_eq!(
        verify_manifest(&public, TARGET, &manifest, &bad),
        Err(ReleaseError::BadSignature)
    );

    // A validly signed message that is not a canonical v2 manifest is still refused.
    for text in [
        format!("gram-release-v1\n0.2.0\n{sha}\n"),
        format!("gram-release-v2\n0.2.0\n{sha}\n"),
        format!("gram-release-v2\n0.2.0\n{TARGET}\n{sha}\nextra\n"),
        format!("gram-release-v2\n0.2.0\n{TARGET}\n{sha}"),
        format!("other-domain\n0.2.0\n{TARGET}\n{sha}\n"),
        format!("gram-release-v2\n../0.2.0\n{TARGET}\n{sha}\n"),
        format!("gram-release-v2\nv0.2.0\n{TARGET}\n{sha}\n"),
        format!("gram-release-v2\n0.2.0\n../{TARGET}\n{sha}\n"),
        format!("gram-release-v2\n0.2.0\n{}\n{sha}\n", TARGET.to_uppercase()),
        format!("gram-release-v2\n0.2.0\n\n{sha}\n"),
        format!("gram-release-v2\n0.2.0\n{TARGET}\n{}\n", sha.to_uppercase()),
        format!("gram-release-v2\n0.2.0\n{TARGET}\nabc\n"),
    ] {
        let signed = sign_with_openssl(text.as_bytes());
        assert_eq!(
            verify_manifest(&public, TARGET, text.as_bytes(), &signed),
            Err(ReleaseError::BadManifest),
            "{text:?}"
        );
    }
    let _ = fs::remove_file(&key);
}
