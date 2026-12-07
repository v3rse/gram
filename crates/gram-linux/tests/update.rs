//! Installing an update switches `versions/current` and asks systemd to restart.
//! The real home directory, the real gram unit and fcitx5 are not used. The
//! production code path runs; only the programs it starts are stand-ins.

#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use gram_core::{file_sha256, platform::VerifiedBuild};
use gram_linux::{ARCHIVE_MARKER, UpdateTools, activate_verified_build, lock_path};

fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "linux-update-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

const TEST_TARGET: &str = "x86_64-unknown-linux-gnu";

fn bundle_for_target(dir: &Path, version: &str, target: &str) -> PathBuf {
    let root = dir.join(format!("pack-{version}-{target}"));
    let tree = root.join(format!("gram-{version}"));
    fs::create_dir_all(tree.join("lib")).unwrap();
    fs::write(tree.join("VERSION"), format!("{version}\n")).unwrap();
    fs::write(tree.join("TARGET"), format!("{target}\n")).unwrap();
    exe(&tree.join("gram"), "#!/bin/sh\nexit 0\n");
    fs::write(tree.join("lib/libgramaddon.so"), b"addon").unwrap();
    let archive = dir.join(format!("gram-{version}-{target}.tar.gz"));
    let status = Command::new("tar")
        .args(["-czf"])
        .arg(&archive)
        .arg("-C")
        .arg(&root)
        .arg(format!("gram-{version}"))
        .status()
        .unwrap();
    assert!(status.success());
    archive
}

fn bundle(dir: &Path, version: &str) -> PathBuf {
    bundle_for_target(dir, version, TEST_TARGET)
}

fn build(dir: &Path, version: &str) -> VerifiedBuild {
    let artifact = bundle(dir, version);
    let sha256_hex = file_sha256(&artifact).unwrap();
    VerifiedBuild {
        version: version.into(),
        target: TEST_TARGET.into(),
        artifact,
        sha256_hex,
    }
}

/// Stand-ins for systemd-run, systemctl and tar. `systemd-run` starts the command
/// after `--` in the background and exits 0, as the real one does once the unit is started.
/// A `fail-gram` or `fail-fcitx` file in `dir` makes that restart fail.
struct Rig {
    dir: PathBuf,
    data: PathBuf,
    tools: UpdateTools,
}

impl Rig {
    fn new(name: &str) -> Self {
        let dir = scratch(name);
        let data = dir.join("data");
        let tools = UpdateTools {
            systemd_run: dir.join("systemd-run"),
            systemctl: dir.join("systemctl"),
            tar: dir.join("tar"),
        };
        exe(
            &tools.systemd_run,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" | cut -c1-120 >> {run}\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\n\"$@\" >/dev/null 2>&1 </dev/null &\nexit 0\n",
                run = dir.join("run-log").display()
            ),
        );
        exe(
            &tools.systemctl,
            &format!(
                "#!/bin/sh\nprintf '%s %s\\n' \"$$\" \"$PPID\" >> {log}\nprintf '%s\\n' \"$*\" >> {log}\ncase \"$*\" in\n  *gram.service*) [ -e {dir}/fail-gram ] && exit 1 ;;\n  *fcitx5*) [ -e {dir}/fail-fcitx ] && exit 1 ;;\nesac\nexit 0\n",
                log = dir.join("systemctl-log").display(),
                dir = dir.display()
            ),
        );
        exe(
            &tools.tar,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {log}\nexec tar \"$@\"\n",
                log = dir.join("tar-log").display()
            ),
        );
        Self { dir, data, tools }
    }

    fn versions(&self) -> PathBuf {
        self.data.join("gram/versions")
    }

    fn install(&self, version: &str) {
        let tree = self.versions().join(version);
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join("VERSION"), format!("{version}\n")).unwrap();
        fs::write(tree.join("marker"), b"keep").unwrap();
        let _ = fs::remove_file(self.versions().join("current"));
        std::os::unix::fs::symlink(version, self.versions().join("current")).unwrap();
    }

    fn current(&self) -> PathBuf {
        fs::read_link(self.versions().join("current")).unwrap()
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    fn outcome(&self) -> String {
        fs::read_to_string(self.data.join("gram/update-outcome")).unwrap_or_default()
    }

    fn activate(&self, build: &VerifiedBuild) -> gram_core::platform::PlatformResult<()> {
        activate_verified_build(&self.data, &self.tools, build)
    }
}

#[test]
fn installing_switches_current_restarts_both_units_and_keeps_the_old_version() {
    let rig = Rig::new("switch");
    rig.install("0.1.0");
    let next = build(&rig.dir, "0.2.0");
    rig.activate(&next).unwrap();

    assert_eq!(rig.current(), PathBuf::from("0.2.0"));
    assert_eq!(
        fs::read(rig.versions().join("0.1.0/marker")).unwrap(),
        b"keep"
    );
    assert!(rig.versions().join("0.2.0/gram").is_file());
    assert!(rig.versions().join("0.2.0/lib/libgramaddon.so").is_file());
    assert_eq!(
        fs::read_to_string(rig.versions().join("0.2.0").join(ARCHIVE_MARKER)).unwrap(),
        format!("{}\n", next.sha256_hex),
        "the tree records the archive digest it came from"
    );
    assert_eq!(
        fs::read_link(rig.versions().join("previous")).unwrap(),
        PathBuf::from("0.1.0")
    );
    assert_eq!(rig.outcome(), "ok 0.2.0\n");

    let text = rig.log("systemctl-log");
    let gram = text.find("--user restart gram.service\n").expect(&text);
    let fcitx = text
        .find("--user restart omarchy-fcitx5.service\n")
        .expect(&text);
    assert!(gram < fcitx, "{text}");
    assert!(!text.contains("sudo"), "{text}");
    let parent = text
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            parts.next()?.parse::<u32>().ok()?;
            parts.next()?.parse::<u32>().ok()
        })
        .expect("the helper records its process");
    assert_ne!(
        parent,
        std::process::id(),
        "gram's own process must not be the one that restarts gram.service"
    );
    let run = rig.log("run-log");
    assert!(
        run.starts_with("--user --collect --quiet --unit gram-finish-update-"),
        "the production path starts a transient user unit: {run}"
    );
    let incoming = rig.data.join("gram/incoming");
    assert!(
        fs::read_dir(&incoming)
            .unwrap()
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().starts_with("stage-")),
        "no stage directory is left"
    );
}

#[test]
fn tar_reads_standard_input_and_only_after_the_digest_matches() {
    let rig = Rig::new("tar");
    rig.install("0.1.0");
    let next = build(&rig.dir, "0.2.0");

    let mut tampered = fs::read(&next.artifact).unwrap();
    tampered[0] ^= 0xff;
    let wrong = rig.dir.join("tampered.tar.gz");
    fs::write(&wrong, &tampered).unwrap();
    let bad = VerifiedBuild {
        artifact: wrong,
        ..next.clone()
    };
    assert!(rig.activate(&bad).is_err());
    assert_eq!(rig.log("tar-log"), "", "tar never sees unverified bytes");
    assert_eq!(rig.current(), PathBuf::from("0.1.0"));
    assert_eq!(
        fs::read(rig.versions().join("0.1.0/marker")).unwrap(),
        b"keep"
    );
    assert!(!rig.versions().join("0.2.0").exists());

    rig.activate(&next).unwrap();
    let tar = rig.log("tar-log");
    assert!(!tar.is_empty());
    assert!(
        !tar.contains(&next.artifact.display().to_string()),
        "tar is not given the path the hash was read from: {tar}"
    );
    assert!(tar.lines().all(|line| line.contains(" -")), "{tar}");
}

#[test]
fn a_bundle_with_a_parent_path_is_not_installed() {
    let rig = Rig::new("escape");
    fs::create_dir_all(rig.versions()).unwrap();
    let archive = rig.dir.join("escape.tar.gz");
    let status = Command::new("python3")
        .arg("-c")
        .arg(
            "import tarfile, sys\n\
             tar = tarfile.open(sys.argv[1], 'w:gz')\n\
             import io\n\
             info = tarfile.TarInfo('../escape')\n\
             payload = b'no'\n\
             info.size = len(payload)\n\
             tar.addfile(info, io.BytesIO(payload))\n\
             tar.close()\n",
        )
        .arg(&archive)
        .status()
        .unwrap();
    assert!(status.success(), "python tar");
    let sha = file_sha256(&archive).unwrap();
    assert!(
        rig.activate(&VerifiedBuild {
            version: "0.2.0".into(),
            target: TEST_TARGET.into(),
            artifact: archive,
            sha256_hex: sha,
        })
        .is_err()
    );
    assert!(!rig.versions().join("current").exists());
    assert!(!rig.dir.join("escape").exists());
}

#[test]
fn failure_to_start_the_restart_restores_the_original_link_target() {
    let rig = Rig::new("start-restart-fails");
    rig.install("0.1.0");
    let current = rig.versions().join("current");
    let original = rig.versions().join("0.1.0");
    fs::remove_file(&current).unwrap();
    std::os::unix::fs::symlink(&original, &current).unwrap();
    exe(&rig.tools.systemd_run, "#!/bin/sh\nexit 1\n");

    assert!(rig.activate(&build(&rig.dir, "0.2.0")).is_err());
    assert_eq!(rig.current(), original);
}

#[test]
fn a_failed_restart_of_gram_still_restarts_fcitx5_and_puts_the_old_version_back() {
    for (failing, name) in [("fail-gram", "gram"), ("fail-fcitx", "fcitx")] {
        let rig = Rig::new(&format!("restart-{name}"));
        rig.install("0.1.0");
        fs::write(rig.dir.join(failing), b"").unwrap();
        let next = build(&rig.dir, "0.2.0");

        assert!(rig.activate(&next).is_err(), "{name}");
        let text = rig.log("systemctl-log");
        assert!(
            text.contains("--user restart omarchy-fcitx5.service\n"),
            "{name}: a failed gram restart must not skip fcitx5: {text}"
        );
        assert!(text.contains("--user restart gram.service\n"), "{name}");
        assert_eq!(
            rig.current(),
            PathBuf::from("0.1.0"),
            "{name}: the old version is active again"
        );
        assert_eq!(
            fs::read(rig.versions().join("0.1.0/marker")).unwrap(),
            b"keep"
        );
        assert!(
            rig.versions().join("0.2.0/gram").is_file(),
            "{name}: the new tree is kept"
        );
        assert!(
            rig.outcome().starts_with("rolled-back 0.2.0"),
            "{name}: {}",
            rig.outcome()
        );
        assert_eq!(
            text.matches("--user restart gram.service\n").count(),
            2,
            "{name}: both units are restarted again after the rollback"
        );

        // The retry is a new install, and the old tree is still there to leave from.
        fs::remove_file(rig.dir.join(failing)).unwrap();
        rig.activate(&next).unwrap();
        assert_eq!(rig.current(), PathBuf::from("0.2.0"));
        assert_eq!(
            fs::read(rig.versions().join("0.1.0/marker")).unwrap(),
            b"keep"
        );
        assert_eq!(rig.outcome(), "ok 0.2.0\n");
    }
}

#[test]
fn a_build_that_is_not_newer_than_the_active_install_is_refused() {
    let rig = Rig::new("not-newer");
    rig.install("0.3.0");
    for version in ["0.2.0", "0.3.0"] {
        let older = build(&rig.dir, version);
        assert!(rig.activate(&older).is_err(), "{version}");
    }
    assert_eq!(rig.current(), PathBuf::from("0.3.0"));
    assert_eq!(rig.log("systemctl-log"), "");
    assert_eq!(rig.log("tar-log"), "", "nothing is unpacked");
}

#[test]
fn a_protected_tree_is_reused_only_for_the_digest_it_came_from() {
    let rig = Rig::new("reuse");
    rig.install("0.1.0");
    let next = build(&rig.dir, "0.2.0");
    // `previous` names a 0.2.0 tree from some other archive.
    let other = rig.versions().join("0.2.0");
    fs::create_dir_all(other.join("lib")).unwrap();
    fs::write(other.join("VERSION"), "0.2.0\n").unwrap();
    fs::write(other.join("TARGET"), format!("{TEST_TARGET}\n")).unwrap();
    fs::write(other.join("gram"), b"not the signed gram").unwrap();
    fs::write(other.join("lib/libgramaddon.so"), b"addon").unwrap();
    fs::write(other.join("live"), b"live").unwrap();
    std::os::unix::fs::symlink("0.2.0", rig.versions().join("previous")).unwrap();

    assert!(
        rig.activate(&next).is_err(),
        "a tree with the right version and files but no matching digest is not accepted"
    );
    assert_eq!(fs::read(other.join("live")).unwrap(), b"live");
    assert_eq!(rig.current(), PathBuf::from("0.1.0"));

    fs::write(other.join(ARCHIVE_MARKER), format!("{}\n", next.sha256_hex)).unwrap();
    rig.activate(&next).unwrap();
    assert_eq!(
        fs::read(other.join("live")).unwrap(),
        b"live",
        "a tree unpacked from the same digest is reused, not replaced"
    );
    assert_eq!(rig.current(), PathBuf::from("0.2.0"));
}

#[test]
fn an_unprotected_tree_of_the_same_version_is_replaced() {
    let rig = Rig::new("replace");
    rig.install("0.1.0");
    let stale = rig.versions().join("0.2.0");
    fs::create_dir_all(&stale).unwrap();
    fs::write(stale.join("leftover"), b"x").unwrap();
    rig.activate(&build(&rig.dir, "0.2.0")).unwrap();
    assert!(!stale.join("leftover").exists());
    assert!(stale.join("gram").is_file());
}

#[test]
fn the_installer_and_the_updater_share_one_lock() {
    let rig = Rig::new("lock");
    rig.install("0.1.0");
    let next = build(&rig.dir, "0.2.0");
    fs::create_dir_all(rig.data.join("gram")).unwrap();
    let held = fs::File::options()
        .create(true)
        .append(true)
        .open(lock_path(&rig.data))
        .unwrap();
    held.lock().unwrap();

    let (done, finished) = mpsc::channel();
    let data = rig.data.clone();
    let tools = rig.tools.clone();
    let worker = thread::spawn(move || {
        let result = activate_verified_build(&data, &tools, &next);
        let _ = done.send(());
        result
    });
    assert!(
        finished.recv_timeout(Duration::from_millis(400)).is_err(),
        "an update waits while the installer holds the lock"
    );
    assert_eq!(rig.current(), PathBuf::from("0.1.0"));
    drop(held);
    finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the update goes on once the lock is free");
    worker.join().unwrap().unwrap();
    assert_eq!(rig.current(), PathBuf::from("0.2.0"));
}

#[test]
fn a_bundle_with_parent_path_and_spaces_is_not_installed() {
    let rig = Rig::new("escape-spaces");
    fs::create_dir_all(rig.versions()).unwrap();
    let archive = rig.dir.join("escape-spaces.tar.gz");
    let status = Command::new("python3")
        .arg("-c")
        .arg(
            "import tarfile, sys, io\n\
             tar = tarfile.open(sys.argv[1], 'w:gz')\n\
             info = tarfile.TarInfo('0.2.0/../escape target')\n\
             payload = b'no'\n\
             info.size = len(payload)\n\
             tar.addfile(info, io.BytesIO(payload))\n\
             tar.close()\n",
        )
        .arg(&archive)
        .status()
        .unwrap();
    assert!(status.success(), "python tar");
    let sha = file_sha256(&archive).unwrap();
    assert!(
        rig.activate(&VerifiedBuild {
            version: "0.2.0".into(),
            target: TEST_TARGET.into(),
            artifact: archive,
            sha256_hex: sha,
        })
        .is_err()
    );
    assert!(!rig.versions().join("current").exists());
}

#[test]
fn a_failed_systemd_run_rolls_current_back() {
    let rig = Rig::new("systemd-run-fail");
    rig.install("0.1.0");
    let failing = rig.dir.join("systemd-run-fail");
    fs::write(&failing, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(
        &failing,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut tools = rig.tools.clone();
    tools.systemd_run = failing;
    let next = build(&rig.dir, "0.2.0");

    assert!(activate_verified_build(&rig.data, &tools, &next).is_err());
    assert_eq!(rig.current(), PathBuf::from("0.1.0"));
}

#[test]
fn activate_refuses_a_bundle_whose_target_does_not_match_the_verified_build() {
    let rig = Rig::new("wrong-target");
    rig.install("0.1.0");
    let wrong_archive = bundle_for_target(&rig.dir, "0.2.0", "aarch64-unknown-linux-gnu");
    let sha = file_sha256(&wrong_archive).unwrap();
    let mismatched = VerifiedBuild {
        version: "0.2.0".into(),
        target: TEST_TARGET.into(),
        artifact: wrong_archive,
        sha256_hex: sha,
    };
    assert!(rig.activate(&mismatched).is_err());
    assert_eq!(rig.current(), PathBuf::from("0.1.0"));
    assert!(!rig.versions().join("0.2.0").exists());
}
