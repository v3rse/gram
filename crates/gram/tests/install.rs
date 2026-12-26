//! The release bundle and the user-level installer (GRAM-44).
//!
//! Every install runs under a temporary home with a fake systemctl. The real
//! home, the real user unit and fcitx5 are not touched.

#![cfg(target_os = "linux")]

#[path = "../../test-support/executable.rs"]
mod executable;

use executable::{copy_executable, write_executable as exe};
use std::{
    fs,
    os::unix::{fs::symlink, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use sha2::{Digest, Sha256};

const RELEASE_URL: &str =
    "https://example.test/releases/download/v0.1.0/gram-0.1.0-x86_64-unknown-linux-gnu.tar.gz";

const SYSTEMCTL: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$HOME/systemctl-log"
user=0
cmd=
unit=
for arg in "$@"; do
    case $arg in
        --user) user=1 ;;
        --now|--quiet) ;;
        enable|disable|start|stop|restart|is-active|is-enabled|daemon-reload) cmd=$arg ;;
        *) unit=$arg ;;
    esac
done
if [ "$user" -ne 1 ]; then
    echo "systemctl must be a user unit" >&2
    exit 1
fi
wants="${XDG_CONFIG_HOME}/systemd/user/graphical-session.target.wants"
active="${XDG_CONFIG_HOME}/systemd/user/${unit}.active"
case $cmd in
    daemon-reload)
        if [ -f "$HOME/interrupt-after-switch" ] &&
           [ "$(cat "$XDG_DATA_HOME/gram/versions/current/.archive-sha256")" = "$(cat "$HOME/interrupt-after-switch")" ]; then
            rm "$HOME/interrupt-after-switch"
            kill -KILL "$PPID"
        fi
        ;;
    enable)
        mkdir -p "$wants"
        ln -sfn "../$unit" "$wants/$unit"
        ;;
    disable)
        rm -f "$wants/$unit"
        ;;
    is-enabled)
        [ -L "$wants/$unit" ]
        ;;
    is-active)
        [ -f "$active" ]
        ;;
    start)
        mkdir -p "$(dirname "$active")"
        : > "$active"
        ;;
    stop) rm -f "$active" ;;
    restart)
        if [ "$unit" = gram.service ]; then
            cat "$XDG_DATA_HOME/gram/versions/current/.archive-sha256" >> "$HOME/restart-digests"
        fi
        if [ -f "${active}.restart-fails" ]; then
            echo "simulated restart failure" >&2
            exit 1
        fi
        # A fake daemon records its pid. A restart stops that one process,
        # the way systemd stops the unit's main process, then starts the unit.
        if [ -f "${active}.pid" ]; then
            pid=$(cat "${active}.pid")
            exe=$(readlink "/proc/$pid/exe" 2>/dev/null || true)
            if [ -n "$exe" ] && [ -x "$exe" ]; then
                echo "$unit exe-intact" >> "$HOME/restart-state"
            else
                echo "$unit exe-missing" >> "$HOME/restart-state"
            fi
            kill "$pid" 2>/dev/null || true
            rm -f "${active}.pid"
        fi
        if [ -f "${active}.restart-fails-once" ]; then
            rm -f "$active" "${active}.restart-fails-once"
            echo "simulated restart failure after stopping the unit" >&2
            exit 1
        fi
        mkdir -p "$(dirname "$active")"
        : > "$active"
        ;;
    *)
        echo "unknown systemctl command" >&2
        exit 1
        ;;
esac
"#;

fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sha256(path: &Path) -> String {
    let bytes = fs::read(path).unwrap();
    format!("{:x}", Sha256::digest(bytes))
}

fn install_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.sh")
}

const ICON_REL_PATHS: &[&str] = &[
    "scalable/apps/gram.svg",
    "symbolic/apps/gram.tray-symbolic.svg",
    "symbolic/apps/gram.tray-muted-symbolic.svg",
    "symbolic/apps/gram.tray-needs-setup-symbolic.svg",
    "16x16/apps/gram.png",
    "22x22/apps/gram.png",
    "24x24/apps/gram.png",
    "32x32/apps/gram.png",
    "48x48/apps/gram.png",
    "64x64/apps/gram.png",
    "128x128/apps/gram.png",
    "256x256/apps/gram.png",
    "512x512/apps/gram.png",
];

const TRAY_ICONS: &[&str] = &[
    "gram.tray-symbolic",
    "gram.tray-muted-symbolic",
    "gram.tray-needs-setup-symbolic",
];

fn bundle(dir: &Path, version: &str) -> PathBuf {
    bundle_mut(dir, version, |_| {})
}

fn bundle_mut(dir: &Path, version: &str, mutate: impl FnOnce(&Path)) -> PathBuf {
    let root = dir.join(format!("tree-{version}"));
    let tree = root.join(format!("gram-{version}"));
    fs::create_dir_all(tree.join("lib")).unwrap();
    fs::create_dir_all(tree.join("share")).unwrap();
    fs::write(tree.join("VERSION"), format!("{version}\n")).unwrap();
    fs::write(tree.join("TARGET"), "x86_64-unknown-linux-gnu\n").unwrap();
    exe(
        &tree.join("gram"),
        "#!/bin/sh\nprintf '%s %s\\n' \"$0\" \"$*\" >> \"$HOME/gram-commands\"\nexit 0\n",
    );
    fs::write(tree.join("model.per-tensor.onnx"), b"weights").unwrap();
    fs::write(tree.join("lib/libgramaddon.so"), b"addon").unwrap();
    fs::write(tree.join("lib/libonnxruntime.so.1.32.0"), b"ort").unwrap();
    fs::write(
        tree.join("share/gram.desktop"),
        include_str!("../../../data/gram.desktop"),
    )
    .unwrap();
    fs::write(
        tree.join("share/gram.service"),
        include_str!("../../../data/gram.service"),
    )
    .unwrap();
    fs::write(
        tree.join("share/gram-addon.conf.in"),
        include_str!("../../../data/gram-addon.conf.in"),
    )
    .unwrap();
    let repo_icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon");
    for rel in ICON_REL_PATHS {
        let src = if rel.ends_with(".svg") {
            repo_icons.join(Path::new(rel).file_name().unwrap())
        } else {
            repo_icons.join("hicolor").join(rel)
        };
        let dst = tree.join("share/icons/hicolor").join(rel);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::copy(&src, &dst).unwrap();
    }
    mutate(&tree);
    let archive = dir.join(format!("gram-{version}.tar.gz"));
    let status = Command::new("tar")
        .args([
            "--sort=name",
            "--mtime=UTC 2026-01-01",
            "--owner=0",
            "--group=0",
            "--numeric-owner",
            "-czf",
        ])
        .arg(&archive)
        .arg("-C")
        .arg(&root)
        .arg(format!("gram-{version}"))
        .status()
        .unwrap();
    assert!(status.success(), "tar failed");
    archive
}

struct Trial {
    home: PathBuf,
    systemctl: PathBuf,
}

impl Trial {
    fn new(name: &str) -> Self {
        let home = scratch(name);
        let bin = home.join("fake-bin");
        fs::create_dir_all(&bin).unwrap();
        exe(
            &bin.join("sudo"),
            "#!/bin/sh\necho sudo >> \"$HOME/forbidden\"\nexit 99\n",
        );
        exe(
            &bin.join("curl"),
            "#!/bin/sh\necho curl >> \"$HOME/forbidden\"\nexit 99\n",
        );
        exe(&bin.join("systemctl"), SYSTEMCTL);
        Self {
            home,
            systemctl: bin.join("systemctl"),
        }
    }

    fn data(&self) -> PathBuf {
        self.home.join("data")
    }

    fn config(&self) -> PathBuf {
        self.home.join("config")
    }

    fn run(&self, bundle: &Path, sha: &str) -> std::process::Output {
        self.run_with(bundle, Some(sha), None)
    }

    fn run_signed(&self, bundle: &Path, sha: &str, public_key: &str) -> std::process::Output {
        let mut command = self.command(&install_script(), None);
        command
            .env("GRAM_BUNDLE", bundle)
            .env("GRAM_SHA256", sha)
            .env("GRAM_UPDATE_PUBLIC_KEY", public_key);
        command.output().unwrap()
    }

    fn run_with(
        &self,
        bundle: &Path,
        sha: Option<&str>,
        extra_path: Option<&Path>,
    ) -> std::process::Output {
        let mut command = self.command(&install_script(), extra_path);
        command.env("GRAM_BUNDLE", bundle);
        if let Some(sha) = sha {
            command.env("GRAM_SHA256", sha);
        } else {
            command.env_remove("GRAM_SHA256");
        }
        command.output().unwrap()
    }

    fn run_script(&self, script: &Path, bundle: &Path, sha: &str) -> std::process::Output {
        let mut command = self.command(script, None);
        command.env("GRAM_BUNDLE", bundle).env("GRAM_SHA256", sha);
        command.output().unwrap()
    }

    /// Install by downloading, with `curl` supplied by the test.
    fn run_download(&self, bundle: &Path, sha: &str, curl_bin: &Path) -> std::process::Output {
        let mut command = self.command(&install_script(), Some(curl_bin));
        command
            .env("GRAM_URL", RELEASE_URL)
            .env("GRAM_FIXTURE_BUNDLE", bundle)
            .env("GRAM_FIXTURE_SHA", sha)
            .env_remove("GRAM_BUNDLE")
            .env_remove("GRAM_SHA256");
        command.output().unwrap()
    }

    fn command(&self, script: &Path, extra_path: Option<&Path>) -> Command {
        fs::create_dir_all(self.data()).unwrap();
        fs::create_dir_all(self.config()).unwrap();
        let fake_bin = self.systemctl.parent().unwrap().display();
        let path = match extra_path {
            Some(dir) => format!("{}:{fake_bin}:/usr/bin:/bin", dir.display()),
            None => format!("{fake_bin}:/usr/bin:/bin"),
        };
        let mut command = Command::new("sh");
        command
            .arg(script)
            .env("HOME", &self.home)
            .env("XDG_DATA_HOME", self.data())
            .env("XDG_CONFIG_HOME", self.config())
            .env("SYSTEMCTL", &self.systemctl)
            .env("PATH", path)
            .env_remove("GRAM_URL")
            .env_remove("GRAM_UPDATE_PUBLIC_KEY")
            .env_remove("GRAM_SIGNING_KEY");
        command
    }
}

fn output_text(output: &std::process::Output) -> String {
    format!(
        "status {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_installed_current(trial: &Trial, version: &str) {
    let current = trial.data().join("gram/versions/current");
    assert_eq!(fs::read_link(&current).unwrap(), PathBuf::from(version));
    assert!(current.join("gram").is_file());
}

fn assert_installed(trial: &Trial, version: &str) {
    let current = trial.data().join("gram/versions/current");
    assert_eq!(
        fs::read_link(&current).unwrap(),
        PathBuf::from(version),
        "current points at the installed version"
    );
    let bin = trial.home.join(".local/bin/gram");
    assert_eq!(
        fs::read_link(&bin).unwrap(),
        trial.data().join("gram/versions/current/gram")
    );
    let library = trial.data().join("gram/versions/current/lib/libgramaddon");
    let descriptor = fs::read_to_string(trial.data().join("fcitx5/addon/gram.conf")).unwrap();
    let library_line = descriptor
        .lines()
        .find(|line| line.starts_with("Library="))
        .unwrap();
    assert_eq!(library_line, format!("Library={}", library.display()));
    assert!(!library_line.ends_with(".so"));
    assert_eq!(
        descriptor,
        include_str!("../../../data/gram-addon.conf.in")
            .replace("@LIBRARY@", &library.display().to_string())
    );
    let unit = fs::read_to_string(trial.config().join("systemd/user/gram.service")).unwrap();
    assert!(unit.contains("ORT_DISABLE_TELEMETRY=1"));
    assert!(unit.contains("RestartSec=2"));
    assert!(unit.contains(&format!(
        "ExecStart={}/gram/versions/current/gram daemon",
        trial.data().display()
    )));
    let desktop = fs::read_to_string(trial.data().join("applications/gram.desktop")).unwrap();
    assert!(
        desktop.contains(&format!(
            "Exec={}/gram/versions/current/gram settings",
            trial.data().display()
        )),
        "{desktop}"
    );
    assert!(desktop.contains("Icon=gram\n"), "{desktop}");
    for rel in ICON_REL_PATHS {
        let installed = trial.data().join("icons/hicolor").join(rel);
        assert!(
            installed.is_file(),
            "missing installed icon {}",
            installed.display()
        );
    }
    assert!(
        trial
            .config()
            .join("systemd/user/graphical-session.target.wants/gram.service")
            .is_symlink(),
        "the user unit is enabled"
    );
    assert!(
        !trial.home.join("forbidden").exists(),
        "no root helper was used"
    );
    assert!(
        !trial.data().join("gram/incoming/stage").exists(),
        "the unpacked stage is removed after install"
    );
    assert!(
        !trial
            .data()
            .join(format!("gram/versions/{version}.partial"))
            .exists()
    );
    assert!(
        !trial
            .data()
            .join(format!("gram/versions/{version}.previous"))
            .exists()
    );
}

#[test]
fn install_refuses_a_bundle_whose_checksum_does_not_match() {
    let trial = Trial::new("bad-checksum");
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run(
        &archive,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    );

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("checksum does not match"), "{stderr}");
    assert!(!trial.data().join("gram/versions").exists());
    assert!(!trial.home.join(".local/bin/gram").exists());
}

#[test]
fn a_bad_checksum_leaves_the_installed_version_in_place() {
    let trial = Trial::new("keep-old");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));

    let second = bundle(&trial.home, "0.2.0");
    let output = trial.run(
        &second,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    );
    assert!(!output.status.success(), "{}", output_text(&output));
    assert_eq!(
        fs::read_link(trial.data().join("gram/versions/current")).unwrap(),
        PathBuf::from("0.1.0")
    );
    assert!(!trial.data().join("gram/versions/0.2.0").exists());
}

#[test]
fn fresh_install_needs_no_root_and_opens_setup() {
    let trial = Trial::new("fresh");
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run(&archive, &sha256(&archive));

    assert!(output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.1.0");
    assert!(trial.data().join("gram/first-run").is_file());
    let commands = fs::read_to_string(trial.home.join("gram-commands")).unwrap();
    assert!(
        commands.contains("/versions/0.1.0.partial/gram install-correction-assets "),
        "assets are provisioned before the version is activated: {commands}"
    );
    assert!(!commands.contains("/versions/current/"));
    let log = fs::read_to_string(trial.home.join("systemctl-log")).unwrap();
    assert!(log.contains("--user enable gram.service\n"), "{log}");
    assert!(log.contains("--user start gram.service\n"), "{log}");
    assert!(!log.contains("restart"), "{log}");
    assert!(!log.contains("stop"), "{log}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("versions/current"), "{stdout}");
}

#[test]
fn install_refuses_to_run_as_root() {
    let trial = Trial::new("root");
    let id_dir = trial.home.join("id-bin");
    fs::create_dir_all(&id_dir).unwrap();
    exe(&id_dir.join("id"), "#!/bin/sh\necho 0\n");
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run_with(&archive, Some(&sha256(&archive)), Some(&id_dir));

    assert!(!output.status.success(), "{}", output_text(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not as root"),
        "{}",
        output_text(&output)
    );
    assert!(!trial.data().join("gram/versions").exists());
}

#[test]
fn rerunning_the_same_version_keeps_the_running_install() {
    let trial = Trial::new("same");
    let archive = bundle(&trial.home, "0.1.0");
    let checksum = sha256(&archive);
    let output = trial.run(&archive, &checksum);
    assert!(output.status.success(), "{}", output_text(&output));
    fs::write(
        trial
            .config()
            .join("systemd/user/omarchy-fcitx5.service.active"),
        "",
    )
    .unwrap();
    let version = trial.data().join("gram/versions/0.1.0");
    fs::write(version.join("canary"), "keep").unwrap();

    let output = trial.run(&archive, &checksum);
    assert!(output.status.success(), "{}", output_text(&output));
    assert_eq!(fs::read_to_string(version.join("canary")).unwrap(), "keep");
    assert_installed(&trial, "0.1.0");
    let log = fs::read_to_string(trial.home.join("systemctl-log")).unwrap();
    assert_eq!(log.matches("--user start gram.service").count(), 1, "{log}");
    assert!(!log.contains("restart"), "{log}");
}

#[test]
fn a_newer_bundle_restarts_the_running_version_and_keeps_its_files() {
    let trial = Trial::new("upgrade");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    let old = trial.data().join("gram/versions/0.1.0");
    fs::write(old.join("canary"), "keep").unwrap();

    let second = bundle(&trial.home, "0.2.0");
    let output = trial.run(&second, &sha256(&second));
    assert!(output.status.success(), "{}", output_text(&output));
    assert_eq!(fs::read_to_string(old.join("canary")).unwrap(), "keep");
    assert_installed(&trial, "0.2.0");
    assert!(trial.data().join("gram/versions/0.2.0/gram").is_file());
    let log = fs::read_to_string(trial.home.join("systemctl-log")).unwrap();
    assert_eq!(log.matches("--user start gram.service").count(), 1, "{log}");
    assert!(!log.contains("--user stop"), "{log}");
    // The running daemon is restarted onto the new version, and the old
    // version's files stay for the process that used them.
    assert!(log.contains("--user restart gram.service"), "{log}");
    assert!(
        !log.contains("restart omarchy-fcitx5.service"),
        "fcitx5 is restarted only when its unit is running: {log}"
    );
    assert_eq!(fs::read_to_string(old.join("canary")).unwrap(), "keep");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Restarted gram.service"),
        "{}",
        output_text(&output)
    );
}

#[test]
fn a_checksum_file_beside_the_bundle_is_accepted() {
    let trial = Trial::new("sha-file");
    let archive = bundle(&trial.home, "0.1.0");
    fs::write(
        format!("{}.sha256", archive.display()),
        format!("{}  bundle\n", sha256(&archive)),
    )
    .unwrap();

    let output = trial.run_with(&archive, None, None);
    assert!(output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.1.0");
}

#[test]
fn a_truncated_installer_does_not_install() {
    let trial = Trial::new("truncated");
    let script = fs::read_to_string(install_script()).unwrap();
    assert_eq!(
        script.lines().next_back().map(str::trim),
        Some("main \"$@\""),
        "the installer runs only from its last line"
    );
    let cut_at = script.find("Installed gram").expect("success message");
    let cut = trial.home.join("install-cut.sh");
    fs::write(&cut, &script[..cut_at]).unwrap();
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run_script(&cut, &archive, &sha256(&archive));

    assert!(
        !trial.data().join("gram/versions/current").exists(),
        "a script cut before it finishes must not install\n{}",
        output_text(&output)
    );
    assert!(!trial.home.join(".local/bin/gram").exists());
}

#[test]
fn a_stale_current_next_does_not_keep_the_old_version() {
    let trial = Trial::new("stale-next");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    symlink("0.1.0", trial.data().join("gram/versions/current.next")).unwrap();

    let second = bundle(&trial.home, "0.2.0");
    let output = trial.run(&second, &sha256(&second));
    assert!(output.status.success(), "{}", output_text(&output));
    assert_eq!(
        fs::read_link(trial.data().join("gram/versions/current")).unwrap(),
        PathBuf::from("0.2.0")
    );
    assert!(!trial.data().join("gram/versions/0.1.0/0.2.0").exists());
}

#[test]
fn install_leaves_a_real_file_at_the_bin_path_untouched() {
    let trial = Trial::new("bin-file");
    let bin = trial.home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("gram"), "user script").unwrap();
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not a gram install"), "{stderr}");
    assert_eq!(fs::read_to_string(bin.join("gram")).unwrap(), "user script");
    assert!(!trial.data().join("gram/versions/current").exists());
}

#[test]
fn install_leaves_a_bin_symlink_outside_gram_untouched() {
    let trial = Trial::new("bin-link");
    let bin = trial.home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    symlink("/usr/bin/true", bin.join("gram")).unwrap();
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("points outside"), "{stderr}");
    assert_eq!(
        fs::read_link(bin.join("gram")).unwrap(),
        PathBuf::from("/usr/bin/true")
    );
    assert!(!trial.data().join("gram/versions/current").exists());
}

#[test]
fn a_download_is_removed_after_a_successful_install() {
    let trial = Trial::new("download");
    let archive = bundle(&trial.home, "0.1.0");
    let sum = sha256(&archive);
    let curl_dir = trial.home.join("curl-bin");
    fs::create_dir_all(&curl_dir).unwrap();
    exe(
        &curl_dir.join("curl"),
        "#!/bin/sh\nout=\nprev=\nfor arg in \"$@\"; do\n    if [ \"$prev\" = \"--output\" ]; then\n        out=$arg\n    fi\n    prev=$arg\ndone\ncase $out in\n    *.sha256)\n        printf '%s\\n' \"$GRAM_FIXTURE_SHA  gram.tar.gz\" > \"$out\"\n        ;;\n    *)\n        cp \"$GRAM_FIXTURE_BUNDLE\" \"$out\"\n        ;;\nesac\n",
    );
    let output = trial.run_download(&archive, &sum, &curl_dir);

    assert!(output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.1.0");
    assert!(!trial.data().join("gram/incoming/gram.tar.gz").exists());
    assert!(
        !trial
            .data()
            .join("gram/incoming/gram.tar.gz.sha256")
            .exists()
    );
}

#[test]
fn a_bundle_missing_a_file_leaves_no_stage() {
    let trial = Trial::new("missing-model");
    let archive = bundle_mut(&trial.home, "0.1.0", |tree| {
        fs::remove_file(tree.join("model.per-tensor.onnx")).unwrap();
    });
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("missing"), "{stderr}");
    assert!(!trial.data().join("gram/incoming/stage").exists());
    assert!(!trial.data().join("gram/versions/current").exists());
}

#[test]
fn a_bundle_missing_an_icon_is_rejected() {
    let trial = Trial::new("missing-icon");
    let archive = bundle_mut(&trial.home, "0.1.0", |tree| {
        fs::remove_file(tree.join("share/icons/hicolor/symbolic/apps/gram.tray-symbolic.svg"))
            .unwrap();
    });
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("missing share/icons/hicolor/symbolic/apps/gram.tray-symbolic.svg"),
        "{stderr}"
    );
    assert!(!trial.data().join("gram/versions/current").exists());
}

#[test]
fn install_rejects_a_bundle_that_contains_a_symlink() {
    let trial = Trial::new("symlink-entry");
    let archive = bundle_mut(&trial.home, "0.1.0", |tree| {
        symlink("gram", tree.join("linked")).unwrap();
    });
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("contains a link"), "{stderr}");
    assert!(!trial.data().join("gram/versions/current").exists());
}

#[test]
fn install_rejects_a_bundle_that_contains_a_hard_link() {
    let trial = Trial::new("hardlink-entry");
    let archive = bundle_mut(&trial.home, "0.1.0", |tree| {
        fs::hard_link(tree.join("VERSION"), tree.join("VERSION-link")).unwrap();
    });
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("contains a link"), "{stderr}");
    assert!(!trial.data().join("gram/versions/current").exists());
}

#[test]
fn install_rejects_a_bundle_tar_cannot_read() {
    let trial = Trial::new("corrupt");
    let archive = trial.home.join("corrupt.tar.gz");
    fs::write(&archive, b"not a tar archive").unwrap();
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not be read"), "{stderr}");
    assert!(!trial.data().join("gram/versions").exists());
}

#[test]
fn reinstalling_a_stopped_version_replaces_its_files() {
    let trial = Trial::new("reinstall-stopped");
    let archive = bundle(&trial.home, "0.1.0");
    let checksum = sha256(&archive);
    let output = trial.run(&archive, &checksum);
    assert!(output.status.success(), "{}", output_text(&output));
    fs::remove_file(trial.config().join("systemd/user/gram.service.active")).unwrap();
    let version = trial.data().join("gram/versions/0.1.0");
    fs::write(version.join("canary"), "old").unwrap();

    let output = trial.run(&archive, &checksum);
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(
        !version.join("canary").exists(),
        "a stopped reinstall replaces the version directory"
    );
    assert_installed(&trial, "0.1.0");
    assert!(version.join("gram").is_file());
    assert_eq!(
        fs::read_link(trial.data().join("gram/versions/current")).unwrap(),
        PathBuf::from("0.1.0")
    );
}

#[test]
fn install_explains_when_systemd_has_no_user_bus() {
    let trial = Trial::new("no-bus");
    exe(
        &trial.systemctl,
        "#!/bin/sh\necho 'Failed to connect to bus: No medium found' >&2\nexit 1\n",
    );
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run(&archive, &sha256(&archive));

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("systemd") && stderr.contains("user session"),
        "{stderr}"
    );
    assert!(
        !trial
            .config()
            .join("systemd/user/graphical-session.target.wants/gram.service")
            .exists()
    );
}

#[test]
fn the_binary_and_arch_package_use_the_cargo_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .arg("version")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), version);

    let pkgver = include_str!("../../../packaging/arch/PKGBUILD")
        .lines()
        .find_map(|line| line.strip_prefix("pkgver="));
    assert_eq!(pkgver, Some(version));
}

#[test]
fn packaging_checks_the_real_executable_and_rejects_a_false_marker() {
    let check = |path: &Path| {
        Command::new("sh")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/check-local-only.sh"))
            .arg(path)
            .env("GRAM_LOCAL_ONLY", "1")
            .output()
            .unwrap()
    };
    let actual = check(Path::new(env!("CARGO_BIN_EXE_gram")));
    assert_eq!(
        actual.status.success(),
        cfg!(feature = "local-only"),
        "{}",
        output_text(&actual)
    );
    let dir = scratch("fake-marker");
    for leaked in [
        "api.openai.com",
        "OpenAiCompatible",
        "GRAM_ANTHROPIC_API_KEY",
    ] {
        let fake = dir.join(leaked);
        exe(&fake, &format!("#!/bin/sh\necho local-only\n# {leaked}\n"));
        let rejected = check(&fake);
        assert!(!rejected.status.success());
        assert!(
            output_text(&rejected).contains("External inference"),
            "{}",
            output_text(&rejected)
        );
    }
}

#[test]
fn release_build_rejects_weights_that_are_not_the_pinned_proofbird_model() {
    let dir = scratch("bad-weights");
    let weights = dir.join("model.per-tensor.onnx");
    fs::write(&weights, b"not the pinned model").unwrap();
    let output = release(&dir, &weights, false);

    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(
            "SHA-256 mismatch for model.per-tensor.onnx. Expected 5526337897d5a46a24843f72044354441f78a0f183fecbb9e9bbcd3b40e64bf5."
        ),
        "{stderr}"
    );
    assert!(
        !dir.join("out")
            .join("gram-0.1.0-x86_64-unknown-linux-gnu.tar.gz")
            .exists()
    );
}

#[test]
fn release_build_packs_the_bundle_and_its_sha256() {
    let dir = scratch("pack");
    let weights = dir.join("model.per-tensor.onnx");
    let runtime = dir.join("libonnxruntime.so.1.32.0");
    fs::write(&weights, b"fixture-weights").unwrap();
    fs::write(&runtime, b"fixture-runtime").unwrap();
    let output = release(&dir, &weights, true);
    assert!(output.status.success(), "{}", output_text(&output));

    let archive = dir.join("out/gram-0.1.0-x86_64-unknown-linux-gnu.tar.gz");
    let digest = sha256(&archive);
    let published = fs::read_to_string(format!("{}.sha256", archive.display())).unwrap();
    assert_eq!(
        published
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap(),
        digest
    );

    let listed = Command::new("tar")
        .args(["-tzf"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(listed.status.success());
    let names = String::from_utf8_lossy(&listed.stdout);
    let prefix = "gram-0.1.0-x86_64-unknown-linux-gnu";
    for path in [
        "gram",
        "VERSION",
        "TARGET",
        "lib/libgramaddon.so",
        "lib/libonnxruntime.so.1.32.0",
        "model.per-tensor.onnx",
        "share/gram.desktop",
        "share/gram.service",
        "share/THIRD_PARTY_LICENSES.txt",
        "share/NOTICE",
        "share/LICENSE",
        "share/gram-addon.conf.in",
        "share/SHA256SUMS",
        "share/onnxruntime/LICENSE",
        "share/onnxruntime/ThirdPartyNotices.txt",
    ] {
        assert!(
            names.contains(&format!("{prefix}/{path}")),
            "missing {prefix}/{path}\n{names}"
        );
    }
    for path in ICON_REL_PATHS {
        let entry = format!("{prefix}/share/icons/hicolor/{path}");
        assert!(names.lines().any(|name| name == entry), "missing {entry}");
    }
    // Quickshell falls back to `<IconThemePath>/<IconName>`, with no extension (#100).
    for icon in TRAY_ICONS {
        assert_eq!(
            tar_entry(&archive, &format!("{prefix}/share/icons/{icon}")),
            tar_entry(
                &archive,
                &format!("{prefix}/share/icons/hicolor/symbolic/apps/{icon}.svg")
            ),
        );
    }

    let notice = tar_entry(&archive, &format!("{prefix}/share/NOTICE"));
    let (upstream, changes) = notice
        .split_once("\nGram changes to Proofbird\n")
        .expect("Gram must identify the modified model after Proofbird's NOTICE");
    assert_eq!(
        format!("{:x}", Sha256::digest(upstream)),
        "b1db6f06881c41881f7defbde425122f6c4c29c1eaec33fea7c43bde4170e7a3"
    );
    assert!(changes.contains("FP32 model.onnx to per-tensor int8"));
    assert!(changes.contains("model.per-tensor.onnx"));
    assert!(notice.contains("Qwen3.5-0.8B"), "{notice}");
    assert!(notice.contains("llama.cpp"), "{notice}");
    assert_eq!(
        tar_entry(
            &archive,
            &format!("{prefix}/share/THIRD_PARTY_LICENSES.txt")
        ),
        "third-party licences\n"
    );
    assert_eq!(
        tar_entry(&archive, &format!("{prefix}/share/onnxruntime/LICENSE")),
        "onnx license\n"
    );
    assert!(
        tar_entry(&archive, &format!("{prefix}/share/gram.service"))
            .contains("ORT_DISABLE_TELEMETRY=1")
    );
    assert_eq!(
        tar_entry(&archive, &format!("{prefix}/share/LICENSE")),
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE")).unwrap()
    );
    assert_eq!(
        tar_entry(&archive, &format!("{prefix}/share/gram-addon.conf.in")),
        include_str!("../../../data/gram-addon.conf.in")
    );
    let verbose = Command::new("tar")
        .args(["-tvzf"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(verbose.status.success(), "{}", output_text(&verbose));
    let modes = String::from_utf8(verbose.stdout).unwrap();
    assert!(
        modes.lines().any(|line| {
            line.starts_with("-rwxr-xr-x ") && line.ends_with(&format!("{prefix}/gram"))
        }),
        "{modes}"
    );
    assert!(
        modes.lines().any(|line| {
            line.starts_with("-rw-r--r-- ") && line.ends_with(&format!("{prefix}/VERSION"))
        }),
        "{modes}"
    );
    let sums = tar_entry(&archive, &format!("{prefix}/share/SHA256SUMS"));
    assert!(sums.contains(&sha256(&weights)), "{sums}");
    assert!(sums.contains(&sha256(&runtime)), "{sums}");
}

fn release(dir: &Path, weights: &Path, fixture: bool) -> std::process::Output {
    let binary = dir.join("gram");
    exe(
        &binary,
        "#!/bin/sh\nif [ \"$1\" = build-info ]; then echo local-only; fi\n",
    );
    let addon = dir.join("libgramaddon.so");
    fs::write(&addon, b"addon").unwrap();
    let runtime = dir.join("libonnxruntime.so.1.32.0");
    if !runtime.exists() {
        fs::write(&runtime, b"runtime").unwrap();
    }
    fs::write(dir.join("LICENSE"), "onnx license\n").unwrap();
    fs::write(dir.join("ThirdPartyNotices.txt"), "onnx notices\n").unwrap();
    fs::write(dir.join("LICENSES"), "third-party licences\n").unwrap();
    let mut command = Command::new("sh");
    command
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-release.sh"))
        .arg("--version")
        .arg("0.1.0")
        .arg("--binary")
        .arg(&binary)
        .arg("--addon")
        .arg(&addon)
        .arg("--runtime")
        .arg(&runtime)
        .arg("--weights")
        .arg(weights)
        .arg("--onnx-license")
        .arg(dir.join("LICENSE"))
        .arg("--onnx-notices")
        .arg(dir.join("ThirdPartyNotices.txt"))
        .arg("--licenses")
        .arg(dir.join("LICENSES"))
        .arg("--out")
        .arg(dir.join("out"));
    if fixture {
        command.arg("--fixture");
    }
    command.output().unwrap()
}

/// Sign `archive` with the real signing script and a throwaway ed25519 key.
/// Writes `<archive>.manifest` and `<archive>.manifest.sig`. Returns the PEM public key.
fn sign_bundle(archive: &Path) -> String {
    let dir = archive.parent().unwrap();
    let key = dir.join("signing-key.pem");
    assert!(
        Command::new("openssl")
            .args(["genpkey", "-algorithm", "Ed25519", "-out"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let pem = fs::read_to_string(&key).unwrap();
    let signed = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/sign-release.sh"))
        .arg(archive)
        .env("GRAM_SIGNING_KEY", &pem)
        .output()
        .unwrap();
    assert!(signed.status.success(), "{}", output_text(&signed));
    let public = Command::new("openssl")
        .args(["pkey", "-in"])
        .arg(&key)
        .args(["-pubout"])
        .output()
        .unwrap();
    assert!(public.status.success());
    let _ = fs::remove_file(&key);
    String::from_utf8(public.stdout).unwrap()
}

fn manifest_path(archive: &Path) -> PathBuf {
    PathBuf::from(format!("{}.manifest", archive.display()))
}

fn manifest_sig_path(archive: &Path) -> PathBuf {
    PathBuf::from(format!("{}.manifest.sig", archive.display()))
}

/// A `curl` stand-in that records every argument and serves fixture files by URL suffix.
const CURL_LOG: &str = "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/curl-args\"\nout=\nprev=\nfor arg in \"$@\"; do\n    if [ \"$prev\" = \"--output\" ]; then\n        out=$arg\n    fi\n    prev=$arg\ndone\ncase $out in\n    *.sha256)\n        printf '%s\\n' \"$GRAM_FIXTURE_SHA  gram.tar.gz\" > \"$out\"\n        ;;\n    */manifest.sig)\n        cp \"$GRAM_FIXTURE_MANIFEST_SIG\" \"$out\"\n        ;;\n    */manifest)\n        cp \"$GRAM_FIXTURE_MANIFEST\" \"$out\"\n        ;;\n    *)\n        cp \"$GRAM_FIXTURE_BUNDLE\" \"$out\"\n        ;;\nesac\n";

#[test]
fn a_signed_download_fetches_the_manifest_before_the_archive_over_https_with_limits() {
    let trial = Trial::new("signed-download");
    let archive = bundle(&trial.home, "0.1.0");
    let public = sign_bundle(&archive);
    let curl_dir = trial.home.join("curl-bin");
    fs::create_dir_all(&curl_dir).unwrap();
    exe(&curl_dir.join("curl"), CURL_LOG);
    let mut command = trial.command(&install_script(), Some(&curl_dir));
    command
        .env("GRAM_URL", RELEASE_URL)
        .env("GRAM_FIXTURE_BUNDLE", &archive)
        .env("GRAM_FIXTURE_MANIFEST", manifest_path(&archive))
        .env("GRAM_FIXTURE_MANIFEST_SIG", manifest_sig_path(&archive))
        .env("GRAM_UPDATE_PUBLIC_KEY", &public)
        .env_remove("GRAM_BUNDLE")
        .env_remove("GRAM_SHA256");
    let output = command.output().unwrap();

    assert!(output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.1.0");
    let calls = fs::read_to_string(trial.home.join("curl-args")).unwrap();
    let urls: Vec<&str> = calls
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .collect();
    assert_eq!(
        urls,
        [
            format!("{RELEASE_URL}.manifest"),
            format!("{RELEASE_URL}.manifest.sig"),
            RELEASE_URL.to_owned()
        ],
        "the signed manifest and its signature come before the archive: {calls}"
    );
    for line in calls.lines() {
        for flag in [
            "--proto =https",
            "--proto-redir =https",
            "--max-filesize",
            "--max-time",
            "--connect-timeout",
        ] {
            assert!(line.contains(flag), "{flag} is missing from: {line}");
        }
    }
    assert!(
        calls
            .lines()
            .next()
            .unwrap()
            .contains("--max-filesize 65536"),
        "a manifest is small: {calls}"
    );
}

#[test]
fn an_unsigned_download_is_also_https_only_and_limited() {
    let trial = Trial::new("unsigned-limits");
    let archive = bundle(&trial.home, "0.1.0");
    let curl_dir = trial.home.join("curl-bin");
    fs::create_dir_all(&curl_dir).unwrap();
    exe(&curl_dir.join("curl"), CURL_LOG);
    let mut command = trial.command(&install_script(), Some(&curl_dir));
    command
        .env("GRAM_URL", RELEASE_URL)
        .env("GRAM_FIXTURE_BUNDLE", &archive)
        .env("GRAM_FIXTURE_SHA", sha256(&archive))
        .env_remove("GRAM_BUNDLE")
        .env_remove("GRAM_SHA256");
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let calls = fs::read_to_string(trial.home.join("curl-args")).unwrap();
    assert_eq!(calls.lines().count(), 2, "{calls}");
    assert!(calls.lines().all(|line| line.contains("--proto =https")
        && line.contains("--proto-redir =https")
        && line.contains("--max-filesize")
        && line.contains("--max-time")));
}

#[test]
fn the_default_url_is_the_release_that_shipped_the_installer() {
    let trial = Trial::new("default-url");
    let archive = bundle(&trial.home, "0.4.2");
    let curl_dir = trial.home.join("curl-bin");
    fs::create_dir_all(&curl_dir).unwrap();
    exe(&curl_dir.join("curl"), CURL_LOG);
    let stamped = trial.home.join("install-0.4.2.sh");
    let text = fs::read_to_string(install_script()).unwrap();
    assert!(text.contains("EMBEDDED_RELEASE_VERSION=''"));
    fs::write(
        &stamped,
        text.replace(
            "EMBEDDED_RELEASE_VERSION=''",
            "EMBEDDED_RELEASE_VERSION='0.4.2'",
        ),
    )
    .unwrap();
    let mut command = trial.command(&stamped, Some(&curl_dir));
    command
        .env("GRAM_FIXTURE_BUNDLE", &archive)
        .env("GRAM_FIXTURE_SHA", sha256(&archive))
        .env_remove("GRAM_URL")
        .env_remove("GRAM_BUNDLE")
        .env_remove("GRAM_SHA256");
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let calls = fs::read_to_string(trial.home.join("curl-args")).unwrap();
    assert!(
        calls.contains(
            "https://github.com/v3rse/gram/releases/download/v0.4.2/gram-0.4.2-x86_64-unknown-linux-gnu.tar.gz"
        ),
        "{calls}"
    );
    assert!(!calls.contains("0.1.0"), "{calls}");

    // A copy that no release stamped has no URL to guess.
    let loose = Trial::new("default-url-loose");
    let mut command = loose.command(&install_script(), Some(&curl_dir));
    command.env_remove("GRAM_URL").env_remove("GRAM_BUNDLE");
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("GRAM_URL"),
        "{}",
        output_text(&output)
    );
}

#[test]
fn the_release_build_stamps_the_installer_with_its_version() {
    let dir = scratch("stamp");
    let weights = dir.join("model.per-tensor.onnx");
    fs::write(&weights, b"fixture-weights").unwrap();
    let packed = pack_with(
        &dir,
        "#!/bin/sh\nif [ \"$1\" = version ]; then printf '%s\\n' 0.4.2; fi\nexit 0\n",
        None,
    );
    assert!(packed.status.success(), "{}", output_text(&packed));
    let stamped = fs::read_to_string(dir.join("out/install.sh")).unwrap();
    assert!(
        stamped.contains("EMBEDDED_RELEASE_VERSION='0.4.2'"),
        "{stamped}"
    );
    assert!(
        stamped.contains("EMBEDDED_UPDATE_PUBLIC_KEY=''"),
        "the release build does not hold a key"
    );
}

#[test]
fn the_bundle_version_comes_from_the_binary() {
    let dir = scratch("bundle-version");
    let weights = dir.join("model.per-tensor.onnx");
    fs::write(&weights, b"fixture-weights").unwrap();
    let matched = pack_with(
        &dir,
        "#!/bin/sh\nif [ \"$1\" = version ]; then printf '%s\\n' 0.4.2; fi\nexit 0\n",
        None,
    );
    assert!(matched.status.success(), "{}", output_text(&matched));
    let archive = dir.join("out/gram-0.4.2-x86_64-unknown-linux-gnu.tar.gz");
    assert_eq!(
        tar_entry(&archive, "gram-0.4.2-x86_64-unknown-linux-gnu/VERSION"),
        "0.4.2\n"
    );

    let mismatch = pack_with(
        &dir,
        "#!/bin/sh\nif [ \"$1\" = version ]; then printf '%s\\n' 0.4.2; fi\nexit 0\n",
        Some("0.1.0"),
    );
    assert!(!mismatch.status.success(), "{}", output_text(&mismatch));
    let stderr = String::from_utf8_lossy(&mismatch.stderr);
    assert!(stderr.contains("does not match"), "{stderr}");

    let missing = pack_with(&dir, "#!/bin/sh\nexit 0\n", None);
    assert!(!missing.status.success(), "{}", output_text(&missing));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("0.1.0"), "{stderr}");
}

fn pack_with(dir: &Path, binary_script: &str, version: Option<&str>) -> std::process::Output {
    let binary = dir.join("gram");
    exe(&binary, binary_script);
    let addon = dir.join("libgramaddon.so");
    fs::write(&addon, b"addon").unwrap();
    let runtime = dir.join("libonnxruntime.so.1.32.0");
    if !runtime.exists() {
        fs::write(&runtime, b"runtime").unwrap();
    }
    fs::write(dir.join("LICENSE"), "onnx license\n").unwrap();
    fs::write(dir.join("ThirdPartyNotices.txt"), "onnx notices\n").unwrap();
    fs::write(dir.join("LICENSES"), "third-party licences\n").unwrap();
    let mut command = Command::new("sh");
    command
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-release.sh"))
        .arg("--binary")
        .arg(&binary)
        .arg("--addon")
        .arg(&addon)
        .arg("--runtime")
        .arg(&runtime)
        .arg("--weights")
        .arg(dir.join("model.per-tensor.onnx"))
        .arg("--onnx-license")
        .arg(dir.join("LICENSE"))
        .arg("--onnx-notices")
        .arg(dir.join("ThirdPartyNotices.txt"))
        .arg("--licenses")
        .arg(dir.join("LICENSES"))
        .arg("--out")
        .arg(dir.join("out"))
        .arg("--fixture");
    if let Some(version) = version {
        command.arg("--version").arg(version);
    }
    command.output().unwrap()
}

#[test]
fn a_configured_key_rejects_a_bad_signature_and_accepts_a_good_one() {
    let dir = scratch("signed-install");
    let archive = bundle(&dir, "0.1.0");
    let public = sign_bundle(&archive);
    let sig_path = manifest_sig_path(&archive);
    let good = fs::read(&sig_path).unwrap();
    let trial = Trial::new("signed-install");

    let mut bad = good.clone();
    bad[0] ^= 0xff;
    fs::write(&sig_path, &bad).unwrap();
    let output = trial.run_signed(&archive, &sha256(&archive), &public);
    assert!(!output.status.success(), "{}", output_text(&output));
    assert!(!trial.data().join("gram/versions/current").exists());

    fs::write(&sig_path, &good).unwrap();
    let output = trial.run_signed(&archive, &sha256(&archive), &public);
    assert!(output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.1.0");
}

#[test]
fn a_signed_install_checks_the_manifest_before_tar_opens_the_archive() {
    let dir = scratch("signed-order");
    let archive = bundle(&dir, "0.1.0");
    let public = sign_bundle(&archive);
    let good = fs::read(manifest_sig_path(&archive)).unwrap();
    let trial = Trial::new("signed-order");
    let tar_dir = trial.home.join("tar-bin");
    fs::create_dir_all(&tar_dir).unwrap();
    exe(
        &tar_dir.join("tar"),
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/tar-log\"\nexec /usr/bin/tar \"$@\"\n",
    );
    let run = |trial: &Trial| {
        let mut command = trial.command(&install_script(), Some(&tar_dir));
        command
            .env("GRAM_BUNDLE", &archive)
            .env("GRAM_UPDATE_PUBLIC_KEY", &public)
            .env_remove("GRAM_SHA256");
        command.output().unwrap()
    };

    // Failures that must stop before any tar run.
    let mut bad = good.clone();
    bad[0] ^= 0xff;
    fs::write(manifest_sig_path(&archive), &bad).unwrap();
    let output = run(&trial);
    assert!(!output.status.success(), "{}", output_text(&output));
    fs::write(manifest_sig_path(&archive), &good).unwrap();

    let manifest = fs::read_to_string(manifest_path(&archive)).unwrap();
    for edited in [
        manifest.replace("0.1.0", "9.9.9"),
        format!("{manifest}extra\n"),
        manifest.trim_end().to_owned(),
    ] {
        fs::write(manifest_path(&archive), edited).unwrap();
        let output = run(&trial);
        assert!(!output.status.success(), "{}", output_text(&output));
    }
    fs::write(manifest_path(&archive), &manifest).unwrap();

    // A different archive under the right manifest fails the digest.
    let other = bundle_mut(&dir.join("other"), "0.1.0", |tree| {
        fs::write(tree.join("extra"), b"different bytes").unwrap();
    });
    let swapped = {
        let mut command = trial.command(&install_script(), Some(&tar_dir));
        command
            .env("GRAM_BUNDLE", &other)
            .env("GRAM_UPDATE_PUBLIC_KEY", &public)
            .env_remove("GRAM_SHA256");
        fs::copy(manifest_path(&archive), manifest_path(&other)).unwrap();
        fs::copy(manifest_sig_path(&archive), manifest_sig_path(&other)).unwrap();
        command.output().unwrap()
    };
    assert!(!swapped.status.success(), "{}", output_text(&swapped));
    assert!(
        !trial.home.join("tar-log").exists(),
        "tar never opened an archive that failed verification: {}",
        fs::read_to_string(trial.home.join("tar-log")).unwrap_or_default()
    );
    assert!(!trial.data().join("gram/versions/current").exists());

    let output = run(&trial);
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(trial.home.join("tar-log").exists());
    assert_installed(&trial, "0.1.0");
}

#[test]
fn a_manifest_signed_for_an_older_version_cannot_replace_a_newer_install() {
    let trial = Trial::new("downgrade");
    let new = bundle(&trial.home, "0.2.0");
    let output = trial.run(&new, &sha256(&new));
    assert!(output.status.success(), "{}", output_text(&output));

    let old_dir = scratch("downgrade-old");
    let old = bundle(&old_dir, "0.1.0");
    let public = sign_bundle(&old);
    let output = trial.run_signed(&old, &sha256(&old), &public);
    assert!(!output.status.success(), "{}", output_text(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("newer"),
        "{}",
        output_text(&output)
    );
    assert_installed(&trial, "0.2.0");
}

/// A process that runs a file from inside an installed version, like the daemon
/// does. It is a copy of `sleep`, so it holds no files and stops by itself.
struct FakeRunner(std::process::Child);

impl FakeRunner {
    fn start(tree: &Path) -> Self {
        let program = tree.join("daemon");
        let sleep = ["/usr/bin/sleep", "/bin/sleep"]
            .iter()
            .find(|path| Path::new(path).exists())
            .expect("sleep");
        copy_executable(Path::new(sleep), &program);
        // Exec the copy so /proc/<pid>/exe is the file under the version.
        let child = Command::new(&program).arg("120").spawn().unwrap();
        Self(child)
    }

    fn alive(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }

    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for FakeRunner {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Make the fake `systemctl restart gram.service` stop this process, as systemd
/// stops the main process of the unit.
fn managed_by_gram_service(trial: &Trial, runner: &FakeRunner) {
    fs::write(
        trial.config().join("systemd/user/gram.service.active.pid"),
        format!("{}\n", runner.0.id()),
    )
    .unwrap();
}

fn other_bytes(trial: &Trial, version: &str) -> PathBuf {
    let dir = trial.home.join("other");
    fs::create_dir_all(&dir).unwrap();
    bundle_mut(&dir, version, |tree| {
        fs::write(tree.join("extra"), b"from a different build").unwrap();
    })
}

#[test]
fn another_build_of_the_running_version_is_restarted_before_the_old_files_go() {
    let trial = Trial::new("other-build");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    let tree = trial.data().join("gram/versions/0.1.0");
    let mut daemon = FakeRunner::start(&tree);
    managed_by_gram_service(&trial, &daemon);

    let other = other_bytes(&trial, "0.1.0");
    let output = trial.run(&other, &sha256(&other));
    assert!(output.status.success(), "{}", output_text(&output));

    // The old build's files were still there when systemd stopped the daemon.
    let state = fs::read_to_string(trial.home.join("restart-state")).unwrap();
    assert_eq!(state, "gram.service exe-intact\n", "{state}");
    assert!(!daemon.alive(), "the restart stopped the old daemon");
    let log = fs::read_to_string(trial.home.join("systemctl-log")).unwrap();
    assert_eq!(
        log.matches("--user restart gram.service").count(),
        1,
        "{log}"
    );
    assert!(tree.join("extra").is_file(), "the new build is in place");
    assert!(
        !trial.data().join("gram/versions/0.1.0.previous").exists(),
        "the old tree is removed once nothing runs from it"
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Restarted gram.service"),
        "{}",
        output_text(&output)
    );
    assert_installed(&trial, "0.1.0");
}

#[test]
fn a_process_still_using_the_old_build_keeps_its_files() {
    let trial = Trial::new("still-used");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    let tree = trial.data().join("gram/versions/0.1.0");
    // Not the service's process: for example an open Settings window.
    let mut window = FakeRunner::start(&tree);

    let other = other_bytes(&trial, "0.1.0");
    let output = trial.run(&other, &sha256(&other));
    assert!(output.status.success(), "{}", output_text(&output));
    let aside = trial.data().join("gram/versions/0.1.0.previous");
    assert!(aside.join("daemon").is_file(), "the old files are kept");
    assert!(window.alive());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("0.1.0.previous"), "{stdout}");
    assert_installed_current(&trial, "0.1.0");

    window.stop();
    let output = trial.run(&other, &sha256(&other));
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(!aside.exists(), "the next install removes the unused tree");
    assert_installed(&trial, "0.1.0");
}

#[test]
fn a_failed_restart_rolls_back_and_leaves_the_old_build_in_place() {
    let trial = Trial::new("restart-fails");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    let tree = trial.data().join("gram/versions/0.1.0");
    fs::write(tree.join("canary"), "old build").unwrap();
    let mut daemon = FakeRunner::start(&tree);
    managed_by_gram_service(&trial, &daemon);
    fs::write(
        trial
            .config()
            .join("systemd/user/gram.service.active.restart-fails-once"),
        "",
    )
    .unwrap();

    let other = other_bytes(&trial, "0.1.0");
    let output = trial.run(&other, &sha256(&other));
    assert!(!output.status.success(), "{}", output_text(&output));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Could not restart gram."),
        "{}",
        output_text(&output)
    );
    assert_eq!(
        fs::read_to_string(tree.join("canary")).unwrap(),
        "old build"
    );
    assert!(!tree.join("extra").exists());
    assert!(!daemon.alive(), "the failed restart stopped the old daemon");
    assert!(
        trial
            .config()
            .join("systemd/user/gram.service.active")
            .is_file(),
        "rollback started the service again"
    );
    assert_eq!(
        fs::read_to_string(trial.home.join("restart-digests")).unwrap(),
        format!("{}\n{}\n", sha256(&other), sha256(&first)),
        "the failed restart targets the new build and rollback restarts the previous build"
    );
    assert!(!trial.data().join("gram/versions/0.1.0.previous").exists());
    assert_installed_current(&trial, "0.1.0");
}

#[test]
fn reinstalling_after_an_interrupted_switch_restarts_the_old_daemon() {
    let trial = Trial::new("interrupted-switch");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    let mut daemon = FakeRunner::start(&trial.data().join("gram/versions/0.1.0"));
    managed_by_gram_service(&trial, &daemon);

    let second = other_bytes(&trial, "0.1.0");
    let checksum = sha256(&second);
    fs::write(trial.home.join("interrupt-after-switch"), &checksum).unwrap();
    let interrupted = trial.run(&second, &checksum);
    assert_eq!(
        interrupted.status.signal(),
        Some(9),
        "{}",
        output_text(&interrupted)
    );
    assert_installed_current(&trial, "0.1.0");
    assert!(
        trial.data().join("gram/versions/current/extra").is_file(),
        "the new files are active"
    );
    assert!(
        daemon.alive(),
        "the old daemon is still running after the switch"
    );

    let output = trial.run(&second, &checksum);
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(!daemon.alive(), "reinstallation restarted the service");
    assert_eq!(
        fs::read_to_string(trial.home.join("restart-digests")).unwrap(),
        format!("{checksum}\n")
    );
    assert_installed(&trial, "0.1.0");

    let output = trial.run(&second, &checksum);
    assert!(output.status.success(), "{}", output_text(&output));
    assert_eq!(
        fs::read_to_string(trial.home.join("restart-digests")).unwrap(),
        format!("{checksum}\n"),
        "a healthy repeat install does not restart the service again"
    );
}

#[test]
fn a_failed_restart_on_retry_restores_the_build_from_before_the_interruption() {
    for version in ["0.1.0", "0.2.0"] {
        let trial = Trial::new("interrupted-rollback");
        let first = bundle(&trial.home, "0.1.0");
        let old_digest = sha256(&first);
        let output = trial.run(&first, &old_digest);
        assert!(output.status.success(), "{}", output_text(&output));
        let unit = trial.config().join("systemd/user/gram.service");
        let old_unit = fs::read(&unit).unwrap();
        let mut daemon = FakeRunner::start(&trial.data().join("gram/versions/0.1.0"));
        managed_by_gram_service(&trial, &daemon);

        let replacement = trial.home.join("replacement");
        fs::create_dir(&replacement).unwrap();
        let second = bundle_mut(&replacement, version, |tree| {
            let unit = tree.join("share/gram.service");
            let template = fs::read_to_string(&unit).unwrap();
            fs::write(unit, format!("{template}\n# replacement\n")).unwrap();
        });
        let checksum = sha256(&second);
        fs::write(trial.home.join("interrupt-after-switch"), &checksum).unwrap();
        let interrupted = trial.run(&second, &checksum);
        assert_eq!(
            interrupted.status.signal(),
            Some(9),
            "{}",
            output_text(&interrupted)
        );
        assert!(
            fs::read_to_string(&unit)
                .unwrap()
                .ends_with("# replacement\n")
        );
        assert!(daemon.alive());

        fs::write(unit.with_extension("service.active.restart-fails-once"), "").unwrap();
        let failed = trial.run(&second, &checksum);
        assert!(!failed.status.success(), "{}", output_text(&failed));
        assert!(String::from_utf8_lossy(&failed.stderr).contains("Could not restart gram."));
        assert_eq!(
            fs::read_to_string(trial.home.join("restart-digests")).unwrap(),
            format!("{checksum}\n{old_digest}\n")
        );
        assert_eq!(fs::read(&unit).unwrap(), old_unit);
        assert_installed(&trial, "0.1.0");
    }
}

#[test]
fn omarchy_fcitx5_is_restarted_only_when_it_runs() {
    let trial = Trial::new("fcitx5");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    fs::write(
        trial
            .config()
            .join("systemd/user/omarchy-fcitx5.service.active"),
        "",
    )
    .unwrap();

    let second = bundle(&trial.home, "0.2.0");
    let output = trial.run(&second, &sha256(&second));
    assert!(output.status.success(), "{}", output_text(&output));
    let log = fs::read_to_string(trial.home.join("systemctl-log")).unwrap();
    let gram = log
        .find("--user restart gram.service")
        .expect("gram restart");
    let fcitx = log
        .find("--user restart omarchy-fcitx5.service")
        .expect("fcitx5 restart");
    assert!(gram < fcitx, "{log}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Restarted omarchy-fcitx5.service"),
        "{}",
        output_text(&output)
    );
}

#[test]
fn a_fcitx5_restart_that_fails_is_reported_and_the_install_stands() {
    let trial = Trial::new("fcitx5-fails");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    let unit = trial
        .config()
        .join("systemd/user/omarchy-fcitx5.service.active");
    fs::write(&unit, "").unwrap();
    fs::write(format!("{}.restart-fails", unit.display()), "").unwrap();

    // Stand in for a process that still maps the old add-on.
    let tree = trial.data().join("gram/versions/0.1.0");
    let _fcitx = FakeRunner::start(&tree.join("lib"));
    // An earlier leftover is still in use, so this install needs a numbered name.
    let prior = trial.data().join("gram/versions/0.1.0.previous");
    fs::create_dir(&prior).unwrap();
    let _prior_process = FakeRunner::start(&prior);

    let second = other_bytes(&trial, "0.1.0");
    let output = trial.run(&second, &sha256(&second));
    assert!(output.status.success(), "{}", output_text(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("systemctl --user restart omarchy-fcitx5.service"),
        "{stdout}"
    );
    assert!(
        stdout.contains("omarchy-fcitx5.service did not restart"),
        "{stdout}"
    );
    assert!(stdout.contains("gram or fcitx5"), "{stdout}");
    assert!(stdout.contains("0.1.0.previous.1"), "{stdout}");
    assert!(
        trial
            .data()
            .join("gram/versions/0.1.0.previous.1/lib/daemon")
            .is_file()
    );
    assert_installed_current(&trial, "0.1.0");
    assert!(tree.join("extra").is_file(), "the new build stays active");
}

#[test]
fn a_running_tree_is_reused_only_for_the_same_archive() {
    let trial = Trial::new("reuse-digest");
    let archive = bundle(&trial.home, "0.1.0");
    let output = trial.run(&archive, &sha256(&archive));
    assert!(output.status.success(), "{}", output_text(&output));
    let tree = trial.data().join("gram/versions/0.1.0");
    assert_eq!(
        fs::read_to_string(tree.join(".archive-sha256")).unwrap(),
        format!("{}\n", sha256(&archive))
    );

    // The same version from different bytes is not "the install that is running".
    let other_dir = trial.home.join("other");
    fs::create_dir_all(&other_dir).unwrap();
    let other = bundle_mut(&other_dir, "0.1.0", |tree| {
        fs::write(tree.join("extra"), b"from a different archive").unwrap();
    });
    let output = trial.run(&other, &sha256(&other));
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(
        tree.join("extra").is_file(),
        "the new bytes replaced the tree"
    );
    assert_eq!(
        fs::read_to_string(tree.join(".archive-sha256")).unwrap(),
        format!("{}\n", sha256(&other))
    );
    assert_installed(&trial, "0.1.0");
}

#[test]
fn the_installer_waits_for_the_updater_lock() {
    let trial = Trial::new("lock");
    let archive = bundle(&trial.home, "0.1.0");
    fs::create_dir_all(trial.data().join("gram")).unwrap();
    let held = fs::File::options()
        .create(true)
        .append(true)
        .open(trial.data().join("gram/install.lock"))
        .unwrap();
    held.lock().unwrap();
    let mut child = trial
        .command(&install_script(), None)
        .env("GRAM_BUNDLE", &archive)
        .env("GRAM_SHA256", sha256(&archive))
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert!(
        child.try_wait().unwrap().is_none(),
        "the installer must wait while the updater holds the lock"
    );
    assert!(!trial.data().join("gram/versions/current").exists());
    drop(held);
    let status = child.wait().unwrap();
    assert!(status.success());
    assert_installed(&trial, "0.1.0");
}

#[test]
fn a_failed_first_install_rolls_back_and_recovers_on_rerun() {
    for fail_cmd in ["enable", "start"] {
        let trial = Trial::new(&format!("fail-{fail_cmd}"));
        let archive = bundle(&trial.home, "0.1.0");
        let checksum = sha256(&archive);
        let broken = format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n    if [ \"$arg\" = \"{fail_cmd}\" ]; then\n        echo \"simulated {fail_cmd} failure\" >&2\n        exit 1\n    fi\ndone\nexec \"{}\" \"$@\"\n",
            trial.systemctl.display()
        );
        let fail_bin = trial.home.join("fail-ctl");
        fs::create_dir_all(&fail_bin).unwrap();
        exe(&fail_bin.join("systemctl"), &broken);
        let mut command = trial.command(&install_script(), None);
        command
            .env("SYSTEMCTL", fail_bin.join("systemctl"))
            .env("GRAM_BUNDLE", &archive)
            .env("GRAM_SHA256", &checksum);
        let failed = command.output().unwrap();
        assert!(!failed.status.success(), "{}", output_text(&failed));

        assert!(
            !trial.data().join("gram/versions/current").exists(),
            "current must be rolled back after {fail_cmd} failure"
        );
        assert!(
            !trial.home.join(".local/bin/gram").exists(),
            "bin symlink must be rolled back after {fail_cmd} failure"
        );
        assert!(
            !trial.data().join("fcitx5/addon/gram.conf").exists(),
            "addon descriptor must be rolled back after {fail_cmd} failure"
        );
        assert!(
            !trial.data().join("applications/gram.desktop").exists(),
            "desktop entry must be rolled back after {fail_cmd} failure"
        );
        for rel in ICON_REL_PATHS {
            assert!(
                !trial.data().join("icons/hicolor").join(rel).exists(),
                "icon {rel} must be rolled back after {fail_cmd} failure"
            );
        }
        assert!(
            !trial.config().join("systemd/user/gram.service").exists(),
            "unit must be rolled back after {fail_cmd} failure"
        );
        assert!(
            !trial.data().join("gram/first-run").exists(),
            "first-run marker must be rolled back after {fail_cmd} failure"
        );
        assert!(
            !trial.data().join("gram/install-complete").exists(),
            "install-complete marker must not exist after failure"
        );

        let recovered = trial.run(&archive, &checksum);
        assert!(recovered.status.success(), "{}", output_text(&recovered));
        assert_installed(&trial, "0.1.0");
        assert!(trial.data().join("gram/first-run").is_file());
        assert!(trial.data().join("gram/install-complete").is_file());
        assert!(
            trial
                .config()
                .join("systemd/user/gram.service.active")
                .is_file(),
            "service must be started on recovery"
        );
    }
}

#[test]
fn rerunning_after_an_incomplete_first_install_reconciles_enable_and_start() {
    let trial = Trial::new("incomplete-first");
    let archive = bundle(&trial.home, "0.1.0");
    let checksum = sha256(&archive);

    // Simulate a prior run that activated current and wrote files, but died
    // before enable/start/completion (so current exists, install-complete does not).
    let version_dir = trial.data().join("gram/versions/0.1.0");
    fs::create_dir_all(&version_dir).unwrap();
    fs::write(version_dir.join("VERSION"), "0.1.0\n").unwrap();
    symlink("0.1.0", trial.data().join("gram/versions/current")).unwrap();
    fs::create_dir_all(trial.config().join("systemd/user")).unwrap();
    fs::write(trial.config().join("systemd/user/gram.service"), "[Unit]\n").unwrap();

    let output = trial.run(&archive, &checksum);
    assert!(output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.1.0");
    assert!(trial.data().join("gram/first-run").is_file());
    assert!(trial.data().join("gram/install-complete").is_file());
    assert!(
        trial
            .config()
            .join("systemd/user/gram.service.active")
            .is_file()
    );
}

#[test]
fn a_failed_upgrade_rolls_back_current_and_unit_files() {
    let trial = Trial::new("failed-upgrade");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    let old_unit = fs::read_to_string(trial.config().join("systemd/user/gram.service")).unwrap();

    // Fail on the second daemon-reload (after files and current are switched).
    let fail_bin = trial.home.join("fail-reload");
    fs::create_dir_all(&fail_bin).unwrap();
    let count_file = trial.home.join("reload-count");
    let wrapper = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n    if [ \"$arg\" = \"daemon-reload\" ]; then\n        n=$(cat \"{}\" 2>/dev/null || echo 0)\n        n=$((n + 1))\n        printf '%s\\n' \"$n\" > \"{}\"\n        if [ \"$n\" -ge 2 ]; then\n            echo 'simulated reload failure' >&2\n            exit 1\n        fi\n    fi\ndone\nexec \"{}\" \"$@\"\n",
        count_file.display(),
        count_file.display(),
        trial.systemctl.display()
    );
    exe(&fail_bin.join("systemctl"), &wrapper);

    let second = bundle(&trial.home, "0.2.0");
    let mut command = trial.command(&install_script(), None);
    command
        .env("SYSTEMCTL", fail_bin.join("systemctl"))
        .env("GRAM_BUNDLE", &second)
        .env("GRAM_SHA256", sha256(&second));
    let failed = command.output().unwrap();
    assert!(!failed.status.success(), "{}", output_text(&failed));

    assert_eq!(
        fs::read_link(trial.data().join("gram/versions/current")).unwrap(),
        PathBuf::from("0.1.0")
    );
    assert_eq!(
        fs::read_to_string(trial.config().join("systemd/user/gram.service")).unwrap(),
        old_unit
    );
    assert!(!trial.data().join("gram/versions/0.2.0").exists());
}

#[test]
fn reset_then_reinstall_enables_gram_and_recreates_first_run() {
    let trial = Trial::new("reset-reinstall");
    let archive = bundle(&trial.home, "0.1.0");
    let checksum = sha256(&archive);
    let first = trial.run(&archive, &checksum);
    assert!(first.status.success(), "{}", output_text(&first));
    let markers = trial.data().join("gram");
    fs::remove_file(markers.join("first-run")).unwrap();
    fs::write(markers.join("setup-complete"), "complete\n").unwrap();

    let reset = Command::new(env!("CARGO_BIN_EXE_gram"))
        .args(["reset", "--yes"])
        .env("HOME", &trial.home)
        .env(
            "PATH",
            format!(
                "{}:/usr/bin:/bin",
                trial.systemctl.parent().unwrap().display()
            ),
        )
        .env("XDG_CONFIG_HOME", trial.config())
        .env("XDG_DATA_HOME", trial.data())
        .env("GRAM_OMARCHY", trial.home.join("no-omarchy"))
        .output()
        .unwrap();
    assert!(reset.status.success(), "{}", output_text(&reset));
    for name in ["install-complete", "setup-complete"] {
        assert!(!markers.join(name).exists(), "{name} survived reset");
    }

    let second = trial.run(&archive, &checksum);
    assert!(second.status.success(), "{}", output_text(&second));
    assert_installed(&trial, "0.1.0");
    assert!(markers.join("first-run").is_file());
    assert!(markers.join("install-complete").is_file());
}

#[test]
fn missing_unit_overrides_a_stale_install_marker_and_respects_the_login_preference() {
    for disabled in [false, true] {
        let trial = Trial::new("missing-unit");
        let archive = bundle(&trial.home, "0.1.0");
        let checksum = sha256(&archive);
        let output = trial.run(&archive, &checksum);
        assert!(output.status.success(), "{}", output_text(&output));
        fs::remove_file(trial.data().join("gram/first-run")).unwrap();
        let unit = trial.config().join("systemd/user/gram.service");
        let wants = trial
            .config()
            .join("systemd/user/graphical-session.target.wants/gram.service");
        fs::remove_file(&unit).unwrap();
        fs::remove_file(&wants).unwrap();
        if disabled {
            let config = trial.config().join("gram/config.toml");
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            fs::write(config, "[general]\nlaunch_at_login = false\n").unwrap();
        }

        let output = trial.run(&archive, &checksum);
        assert!(output.status.success(), "{}", output_text(&output));
        assert!(unit.is_file());
        assert_eq!(wants.is_symlink(), !disabled);
        assert!(trial.data().join("gram/first-run").is_file());
    }
}

#[test]
fn rerunning_keeps_a_disabled_launch_preference() {
    let trial = Trial::new("keep-launch-pref");
    let first = bundle(&trial.home, "0.1.0");
    let output = trial.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    // Simulate first run completed and user disabled launch at login.
    fs::remove_file(trial.data().join("gram/first-run")).unwrap();
    fs::create_dir_all(trial.config().join("gram")).unwrap();
    fs::write(
        trial.config().join("gram/config.toml"),
        "[general]\nlaunch_at_login = false\n",
    )
    .unwrap();
    fs::remove_file(
        trial
            .config()
            .join("systemd/user/graphical-session.target.wants/gram.service"),
    )
    .unwrap();

    let second = bundle(&trial.home, "0.2.0");
    let output = trial.run(&second, &sha256(&second));
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(
        !trial
            .config()
            .join("systemd/user/graphical-session.target.wants/gram.service")
            .exists(),
        "must not re-enable gram.service when launch_at_login = false"
    );
    assert!(
        !trial.data().join("gram/first-run").exists(),
        "upgrade must not recreate first-run"
    );

    // Also when the user disabled the unit directly (no config.toml entry).
    let manual = Trial::new("keep-disabled-unit");
    let first = bundle(&manual.home, "0.1.0");
    let output = manual.run(&first, &sha256(&first));
    assert!(output.status.success(), "{}", output_text(&output));
    fs::remove_file(manual.data().join("gram/first-run")).unwrap();
    fs::remove_file(
        manual
            .config()
            .join("systemd/user/graphical-session.target.wants/gram.service"),
    )
    .unwrap();
    let second = bundle(&manual.home, "0.2.0");
    let output = manual.run(&second, &sha256(&second));
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(
        !manual
            .config()
            .join("systemd/user/graphical-session.target.wants/gram.service")
            .exists(),
        "must keep unit disabled when prior install completed and unit was disabled"
    );
}

#[test]
fn sign_release_rejects_v_prefixed_version() {
    let dir = scratch("sign-v-prefix");
    let archive = bundle(&dir, "v0.1.0");
    let key = dir.join("key.pem");
    assert!(
        Command::new("openssl")
            .args(["genpkey", "-algorithm", "Ed25519", "-out"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let output = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/sign-release.sh"))
        .arg(&archive)
        .env("GRAM_SIGNING_KEY", fs::read_to_string(&key).unwrap())
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", output_text(&output));
    assert!(!manifest_path(&archive).exists());
    let _ = fs::remove_file(&key);
}

#[test]
fn release_build_refuses_a_target_that_disagrees_with_the_binary() {
    let dir = scratch("target-mismatch");
    let weights = dir.join("model.per-tensor.onnx");
    fs::write(&weights, b"weights").unwrap();
    let binary = dir.join("gram");
    exe(
        &binary,
        "#!/bin/sh\ncase \"$1\" in\n  version) echo 0.1.0 ;;\n  target) echo x86_64-unknown-linux-gnu ;;\n  licenses) echo lic ;;\nesac\n",
    );
    let addon = dir.join("libgramaddon.so");
    fs::write(&addon, b"addon").unwrap();
    let runtime = dir.join("libonnxruntime.so.1.32.0");
    fs::write(&runtime, b"runtime").unwrap();
    fs::write(dir.join("LICENSE"), "onnx license\n").unwrap();
    fs::write(dir.join("ThirdPartyNotices.txt"), "onnx notices\n").unwrap();
    fs::write(dir.join("LICENSES"), "third-party licences\n").unwrap();

    let output = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-release.sh"))
        .args([
            "--version",
            "0.1.0",
            "--target",
            "aarch64-unknown-linux-gnu",
        ])
        .arg("--binary")
        .arg(&binary)
        .arg("--addon")
        .arg(&addon)
        .arg("--runtime")
        .arg(&runtime)
        .arg("--weights")
        .arg(&weights)
        .arg("--onnx-license")
        .arg(dir.join("LICENSE"))
        .arg("--onnx-notices")
        .arg(dir.join("ThirdPartyNotices.txt"))
        .arg("--licenses")
        .arg(dir.join("LICENSES"))
        .arg("--out")
        .arg(dir.join("out"))
        .arg("--fixture")
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does not match the binary's target"),
        "{stderr}"
    );
}

#[test]
fn install_compares_versions_like_is_newer() {
    let trial = Trial::new("is-newer-order");
    let base = bundle(&trial.home, "0.2.0");
    let output = trial.run(&base, &sha256(&base));
    assert!(output.status.success(), "{}", output_text(&output));

    // Pre-release of the same major.minor.patch is NOT newer than the release.
    let rc_dir = scratch("is-newer-rc");
    let rc = bundle(&rc_dir, "0.2.0-rc1");
    let output = trial.run(&rc, &sha256(&rc));
    assert!(!output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.2.0");

    // 0.10.0 IS newer than 0.2.0.
    let newer_dir = scratch("is-newer-ten");
    let ten = bundle(&newer_dir, "0.10.0");
    let output = trial.run(&ten, &sha256(&ten));
    assert!(output.status.success(), "{}", output_text(&output));
    assert_installed(&trial, "0.10.0");
}

#[test]
fn remote_signed_install_verifies_manifest_before_fetching_archive() {
    let trial = Trial::new("signed-verify-before-fetch");
    let archive = bundle(&trial.home, "0.1.0");
    let public = sign_bundle(&archive);
    let sig_path = manifest_sig_path(&archive);
    let mut bad_sig = fs::read(&sig_path).unwrap();
    bad_sig[0] ^= 0xff;
    fs::write(&sig_path, &bad_sig).unwrap();

    let curl_dir = trial.home.join("curl-bin");
    fs::create_dir_all(&curl_dir).unwrap();
    exe(&curl_dir.join("curl"), CURL_LOG);

    let mut command = trial.command(&install_script(), Some(&curl_dir));
    command
        .env(
            "GRAM_URL",
            "https://example.invalid/gram-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
        )
        .env("GRAM_UPDATE_PUBLIC_KEY", &public)
        .env("GRAM_FIXTURE_BUNDLE", &archive)
        .env("GRAM_FIXTURE_MANIFEST", manifest_path(&archive))
        .env("GRAM_FIXTURE_MANIFEST_SIG", &sig_path)
        .env_remove("GRAM_BUNDLE")
        .env_remove("GRAM_SHA256");
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{}", output_text(&output));
    let calls = fs::read_to_string(trial.home.join("curl-args")).unwrap();
    assert!(calls.contains(".manifest"), "{calls}");
    assert!(calls.contains(".manifest.sig"), "{calls}");
    assert!(
        !calls.contains("gram-0.1.0-x86_64-unknown-linux-gnu.tar.gz --max"),
        "bad signature must reject before fetching the archive:\n{calls}"
    );
    assert!(
        !calls.lines().any(|line| line.ends_with("/gram.tar.gz")
            || (line.contains("gram-0.1.0-x86_64-unknown-linux-gnu.tar.gz")
                && !line.contains(".manifest"))),
        "must not fetch the archive after manifest verification fails:\n{calls}"
    );
}

#[test]
fn remote_signed_install_refuses_old_v1_and_wrong_target_manifests_before_fetch() {
    let dir = scratch("signed-platform-and-v1");
    let key = dir.join("key.pem");
    assert!(
        Command::new("openssl")
            .args(["genpkey", "-algorithm", "Ed25519", "-out"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let public = String::from_utf8(
        Command::new("openssl")
            .args(["pkey", "-in"])
            .arg(&key)
            .arg("-pubout")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let sign_raw = |name: &str, content: &str| -> (PathBuf, PathBuf) {
        let m = dir.join(format!("{name}.manifest"));
        let s = dir.join(format!("{name}.manifest.sig"));
        fs::write(&m, content).unwrap();
        assert!(
            Command::new("openssl")
                .args(["pkeyutl", "-sign", "-inkey"])
                .arg(&key)
                .args(["-rawin", "-in"])
                .arg(&m)
                .arg("-out")
                .arg(&s)
                .status()
                .unwrap()
                .success()
        );
        (m, s)
    };

    let archive = bundle(&dir, "0.2.0");
    let sha = sha256(&archive);
    let cases = [
        ("v1", format!("gram-release-v1\n0.2.0\n{sha}\n")),
        (
            "wrong-target",
            format!("gram-release-v2\n0.2.0\naarch64-apple-darwin\n{sha}\n"),
        ),
    ];

    for (label, manifest_text) in cases {
        let trial = Trial::new(&format!("signed-refuse-{label}"));
        let (m, s) = sign_raw(label, &manifest_text);
        let curl_dir = trial.home.join("curl-bin");
        fs::create_dir_all(&curl_dir).unwrap();
        exe(&curl_dir.join("curl"), CURL_LOG);

        let mut command = trial.command(&install_script(), Some(&curl_dir));
        command
            .env(
                "GRAM_URL",
                "https://example.invalid/gram-0.2.0-x86_64-unknown-linux-gnu.tar.gz",
            )
            .env("GRAM_UPDATE_PUBLIC_KEY", &public)
            .env("GRAM_FIXTURE_BUNDLE", &archive)
            .env("GRAM_FIXTURE_MANIFEST", &m)
            .env("GRAM_FIXTURE_MANIFEST_SIG", &s)
            .env_remove("GRAM_BUNDLE")
            .env_remove("GRAM_SHA256");
        let output = command.output().unwrap();
        assert!(
            !output.status.success(),
            "{label} manifest must be refused: {}",
            output_text(&output)
        );
        let calls = fs::read_to_string(trial.home.join("curl-args")).unwrap();
        assert!(
            !calls.lines().any(|line| line.ends_with("/gram.tar.gz")
                || (line.contains("gram-0.2.0-x86_64-unknown-linux-gnu.tar.gz")
                    && !line.contains(".manifest"))),
            "{label}: must not fetch the archive after manifest refusal:\n{calls}"
        );
    }

    // A local bundle whose TARGET file names another platform is also refused.
    let trial = Trial::new("wrong-bundle-target");
    let wrong_archive = bundle_mut(&trial.home, "0.2.0", |tree| {
        fs::write(tree.join("TARGET"), "aarch64-unknown-linux-gnu\n").unwrap();
    });
    let output = trial.run(&wrong_archive, &sha256(&wrong_archive));
    assert!(
        !output.status.success(),
        "wrong-target bundle must be refused: {}",
        output_text(&output)
    );
    let _ = fs::remove_file(&key);
}

fn tar_entry(archive: &Path, name: &str) -> String {
    let output = Command::new("tar")
        .args(["-xOzf"])
        .arg(archive)
        .arg(name)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn release_build_and_prepare_proofbird_fail_closed_for_unpinned_targets() {
    let dir = scratch("unpinned-targets");
    let weights = dir.join("model.per-tensor.onnx");
    let runtime = dir.join("libonnxruntime.so.1.32.0");
    fs::write(&weights, b"weights").unwrap();
    fs::write(&runtime, b"runtime").unwrap();
    let binary = dir.join("gram");
    exe(
        &binary,
        "#!/bin/sh\ncase \"$1\" in\n  version) echo 0.1.0 ;;\n  target) echo riscv64gc-unknown-linux-gnu ;;\n  licenses) echo lic ;;\nesac\n",
    );
    let addon = dir.join("libgramaddon.so");
    fs::write(&addon, b"addon").unwrap();
    fs::write(dir.join("LICENSE"), "onnx license\n").unwrap();
    fs::write(dir.join("ThirdPartyNotices.txt"), "onnx notices\n").unwrap();
    fs::write(dir.join("LICENSES"), "third-party licences\n").unwrap();

    let build_release =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-release.sh");

    let non_fixture = Command::new("sh")
        .arg(&build_release)
        .args([
            "--version",
            "0.1.0",
            "--target",
            "riscv64gc-unknown-linux-gnu",
        ])
        .arg("--binary")
        .arg(&binary)
        .arg("--addon")
        .arg(&addon)
        .arg("--runtime")
        .arg(&runtime)
        .arg("--weights")
        .arg(&weights)
        .arg("--onnx-license")
        .arg(dir.join("LICENSE"))
        .arg("--onnx-notices")
        .arg(dir.join("ThirdPartyNotices.txt"))
        .arg("--licenses")
        .arg(dir.join("LICENSES"))
        .arg("--out")
        .arg(dir.join("out"))
        .output()
        .unwrap();
    assert!(
        !non_fixture.status.success(),
        "{}",
        output_text(&non_fixture)
    );
    let stderr = String::from_utf8_lossy(&non_fixture.stderr);
    assert!(stderr.contains("riscv64gc-unknown-linux-gnu"), "{stderr}");
    assert!(stderr.contains("No pinned release assets"), "{stderr}");
    assert!(!dir.join("out").exists());

    let fetch = Command::new("sh")
        .arg(&build_release)
        .args([
            "--fetch",
            "--version",
            "0.1.0",
            "--target",
            "riscv64gc-unknown-linux-gnu",
        ])
        .arg("--binary")
        .arg(&binary)
        .arg("--addon")
        .arg(&addon)
        .arg("--out")
        .arg(dir.join("out-fetch"))
        .output()
        .unwrap();
    assert!(!fetch.status.success(), "{}", output_text(&fetch));
    let fetch_stderr = String::from_utf8_lossy(&fetch.stderr);
    assert!(
        fetch_stderr.contains("riscv64gc-unknown-linux-gnu"),
        "{fetch_stderr}"
    );
    assert!(
        fetch_stderr.contains("No pinned release assets"),
        "{fetch_stderr}"
    );
    assert!(!dir.join("out-fetch/cache").exists());

    let prepare = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/prepare-proofbird.py");
    let py_unknown = Command::new("python3")
        .arg(&prepare)
        .args(["--runtime", "--target", "riscv64gc-unknown-linux-gnu"])
        .output()
        .unwrap();
    assert!(!py_unknown.status.success(), "{}", output_text(&py_unknown));
    let py_unknown_err = String::from_utf8_lossy(&py_unknown.stderr);
    assert!(
        py_unknown_err.contains("riscv64gc-unknown-linux-gnu"),
        "{py_unknown_err}"
    );
}
