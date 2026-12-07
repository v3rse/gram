//! Install a build the core has already verified, then restart gram and fcitx5.
//!
//! The active install is `~/.local/share/gram/versions/current` (ADR 0001). Switching
//! that symlink is the whole install. Older version directories stay on disk.
//!
//! One lock file, `gram/install.lock`, serialises this code with `scripts/install.sh`.
//! Whoever holds it may read `versions/current` and change it.

use std::{
    fs::{self, File},
    io::{self, Seek, SeekFrom},
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

use gram_core::platform::{PlatformError, PlatformResult, VerifiedBuild};

/// How long to wait for the installer or another update to let go of the lock.
const LOCK_WAIT: Duration = Duration::from_secs(120);
/// How long the daemon waits to hear how the restart ended. A restart that works
/// ends this process first, so the wait only runs out when something is wrong.
const RESTART_WAIT: Duration = Duration::from_secs(45);
/// The file inside a version directory that names the archive it was unpacked from.
pub const ARCHIVE_MARKER: &str = ".archive-sha256";

/// The programs an install runs. Production uses [`UpdateTools::system`]. A test
/// points them at stand-ins, and the same code path runs.
#[derive(Clone, Debug)]
pub struct UpdateTools {
    pub systemd_run: PathBuf,
    pub systemctl: PathBuf,
    pub tar: PathBuf,
}

impl UpdateTools {
    pub fn system() -> Self {
        let named = |variable: &str, default: &str| {
            std::env::var_os(variable)
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| PathBuf::from(default))
        };
        Self {
            systemd_run: named("GRAM_SYSTEMD_RUN", "systemd-run"),
            systemctl: crate::autostart::systemctl_program(),
            tar: PathBuf::from("tar"),
        }
    }
}

/// Unpack `build` under `data_home/gram/versions`, point `current` at it, and
/// ask systemd to restart the user units from outside this process. Nothing
/// outside `data_home` is written.
///
/// Under the shared lock, this:
///
/// 1. opens the archive once and hashes it. Only the bytes of that open file,
///    which hashed to the signed digest, are ever given to `tar`;
/// 2. refuses a build that is not newer than the version `current` points at;
/// 3. reuses an existing directory of that version only when it was unpacked
///    from the same digest, and never deletes one `current` or `previous` names;
/// 4. switches the symlinks and has a transient unit restart gram and fcitx5.
///    The unit puts `current` back if either restart fails, and records the outcome.
///
/// It returns `Ok` only when the restart finished, or this process was stopped by it.
pub fn activate_verified_build(
    data_home: &Path,
    tools: &UpdateTools,
    build: &VerifiedBuild,
) -> PlatformResult<()> {
    if !safe_component(&build.version) {
        return Err(PlatformError::Unavailable);
    }
    let gram = data_home.join("gram");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&gram)
        .map_err(|_| PlatformError::Unavailable)?;
    let lock = lock_path(data_home);
    let held = hold(&lock)?;
    let outcome = gram.join("update-outcome");
    let _ = fs::remove_file(&outcome);

    let digest = build.sha256_hex.trim().to_ascii_lowercase();
    let mut archive = File::open(&build.artifact).map_err(|_| PlatformError::Unavailable)?;
    if hash(&mut archive)? != digest {
        return Err(PlatformError::Unavailable);
    }

    let versions = gram.join("versions");
    fs::create_dir_all(&versions).map_err(|_| PlatformError::Unavailable)?;
    let current = versions.join("current");
    let original_target = match fs::read_link(&current) {
        Ok(target) => Some(target),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(PlatformError::Unavailable),
    };
    let active = active_version(&versions);
    if let Some(active) = &active
        && !gram_core::is_newer(&build.version, active)
    {
        return Err(PlatformError::Unavailable);
    }

    let incoming = gram.join("incoming");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&incoming)
        .map_err(|_| PlatformError::Unavailable)?;
    remove_stages(&incoming);
    let stage = incoming.join(format!(
        "stage-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(|_| PlatformError::Unavailable)?;
    let result = place(&versions, &stage, &mut archive, tools, build, &digest);
    let _ = fs::remove_dir_all(&stage);
    result?;

    remember_previous(&versions, &build.version)?;
    switch_link(&versions, "current", &build.version)?;
    let unit = start_restart(
        &gram,
        &versions,
        &lock,
        tools,
        original_target.as_deref().unwrap_or_else(|| Path::new("")),
        &build.version,
    );
    if unit.is_err() {
        match &original_target {
            Some(old) => {
                let _ = switch_link(&versions, "current", old);
            }
            None => {
                let _ = fs::remove_file(&current);
            }
        }
    }
    // The helper takes this lock itself when it has to roll back.
    drop(held);
    unit?;
    wait_for_outcome(&gram.join("update-outcome"))
}

fn place(
    versions: &Path,
    stage: &Path,
    archive: &mut File,
    tools: &UpdateTools,
    build: &VerifiedBuild,
    digest: &str,
) -> PlatformResult<()> {
    let root = unpack(&tools.tar, archive, stage)?;
    if !tree_matches(&root, &build.version, &build.target) {
        return Err(PlatformError::Unavailable);
    }
    fs::write(root.join(ARCHIVE_MARKER), format!("{digest}\n"))
        .map_err(|_| PlatformError::Unavailable)?;

    let dest = versions.join(&build.version);
    if fs::symlink_metadata(&dest).is_ok() {
        if tree_matches(&dest, &build.version, &build.target)
            && marker(&dest).as_deref() == Some(digest)
        {
            return Ok(());
        }
        if protected(versions, &build.version) {
            return Err(PlatformError::Unavailable);
        }
        fs::remove_dir_all(&dest).map_err(|_| PlatformError::Unavailable)?;
    }
    fs::rename(&root, &dest).map_err(|_| PlatformError::Unavailable)
}

/// Hold the lock the installer script shares. Waits for a holder, up to [`LOCK_WAIT`].
fn hold(path: &Path) -> PlatformResult<File> {
    let file = File::options()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| PlatformError::Unavailable)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return Err(PlatformError::Unavailable),
        }
    }
}

/// The lock file `scripts/install.sh` also takes.
pub fn lock_path(data_home: &Path) -> PathBuf {
    data_home.join("gram/install.lock")
}

fn hash(file: &mut File) -> PlatformResult<String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|_| PlatformError::Unavailable)?;
    gram_core::reader_sha256(file).map_err(|_| PlatformError::Unavailable)
}

/// The version of the install `current` points at, from its `VERSION` file.
fn active_version(versions: &Path) -> Option<String> {
    let text = fs::read_to_string(versions.join("current/VERSION")).ok()?;
    gram_core::version_name(text.lines().next()?.trim())
}

fn marker(tree: &Path) -> Option<String> {
    Some(
        fs::read_to_string(tree.join(ARCHIVE_MARKER))
            .ok()?
            .trim()
            .to_owned(),
    )
}

fn tree_matches(root: &Path, version: &str, target: &str) -> bool {
    let installed = fs::read_to_string(root.join("VERSION"))
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    let installed_target = fs::read_to_string(root.join("TARGET"))
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    installed == version
        && installed_target == target
        && gram_core::target_name(&installed_target).as_deref() == Some(target)
        && root.join("gram").is_file()
        && root.join("lib/libgramaddon.so").is_file()
}

/// `current` and `previous` are the active install and the rollback. Neither
/// directory is removed.
fn protected(versions: &Path, version: &str) -> bool {
    link_name(&versions.join("current")).as_deref() == Some(version)
        || link_name(&versions.join("previous")).as_deref() == Some(version)
}

fn link_name(path: &Path) -> Option<String> {
    let target = fs::read_link(path).ok()?;
    let name = target.file_name()?.to_str()?;
    safe_component(name).then(|| name.to_owned())
}

fn remember_previous(versions: &Path, next_version: &str) -> PlatformResult<()> {
    let Some(name) = link_name(&versions.join("current")) else {
        return Ok(());
    };
    if name == next_version {
        return Ok(());
    }
    switch_link(versions, "previous", &name)
}

fn switch_link(versions: &Path, name: &str, target: impl AsRef<Path>) -> PlatformResult<()> {
    let link = versions.join(name);
    if let Ok(meta) = fs::symlink_metadata(&link)
        && !meta.file_type().is_symlink()
    {
        return Err(PlatformError::Unavailable);
    }
    let next = versions.join(format!("{name}.next"));
    if fs::symlink_metadata(&next).is_ok() {
        let _ = fs::remove_file(&next);
    }
    symlink(target, &next).map_err(|_| PlatformError::Unavailable)?;
    fs::rename(&next, &link).map_err(|_| PlatformError::Unavailable)?;
    Ok(())
}

/// The script a transient unit runs. Restarting `gram.service` stops this
/// daemon, so the work cannot be a child of it. Both restarts always run. When
/// either fails, `current` goes back to the old tree (both trees stay on disk),
/// both units restart again, and the outcome is written for the daemon to read.
///
/// Arguments: systemctl, versions dir, old link target, new version, outcome file, lock file.
const RESTART_SCRIPT: &str = r#"set -u
systemctl=$1 versions=$2 old=$3 new=$4 outcome=$5 lock=$6
note() { printf '%s\n' "$1" > "$outcome.tmp" && mv -f "$outcome.tmp" "$outcome"; }
failed=0
"$systemctl" --user restart gram.service || failed=1
"$systemctl" --user restart omarchy-fcitx5.service || failed=1
if [ "$failed" -eq 0 ]; then
    note "ok $new"
    exit 0
fi
state=failed
if [ -n "$old" ] && (cd "$versions" && [ -d "$old" ]); then
    exec 9>>"$lock"
    flock 9
    # Only while this update is still the active one. A newer install is left alone.
    if [ "$(readlink "$versions/current")" = "$new" ]; then
        if ln -sfn -- "$old" "$versions/current.next" && mv -Tf "$versions/current.next" "$versions/current"; then
            state=rolled-back
        fi
    fi
    exec 9>&-
    "$systemctl" --user restart gram.service || true
    "$systemctl" --user restart omarchy-fcitx5.service || true
fi
note "$state $new"
exit 1
"#;

/// Start the transient unit that runs [`RESTART_SCRIPT`].
fn start_restart(
    gram: &Path,
    versions: &Path,
    lock: &Path,
    tools: &UpdateTools,
    old: &Path,
    new: &str,
) -> PlatformResult<()> {
    let unit = format!(
        "gram-finish-update-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    );
    let started = Command::new(&tools.systemd_run)
        .args([
            "--user",
            "--collect",
            "--quiet",
            "--unit",
            &unit,
            "--",
            "sh",
            "-c",
        ])
        .arg(RESTART_SCRIPT)
        .arg("gram-finish-update")
        .arg(&tools.systemctl)
        .arg(versions)
        .arg(old)
        .arg(new)
        .arg(gram.join("update-outcome"))
        .arg(lock)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| PlatformError::Unavailable)?;
    if started.success() {
        Ok(())
    } else {
        Err(PlatformError::Unavailable)
    }
}

/// The restart of gram.service ends this process, so a daemon that is still
/// here either has the outcome or has a restart that went wrong.
fn wait_for_outcome(outcome: &Path) -> PlatformResult<()> {
    let waited = Instant::now();
    while waited.elapsed() < RESTART_WAIT {
        if let Ok(text) = fs::read_to_string(outcome) {
            return if text.starts_with("ok ") {
                Ok(())
            } else {
                Err(PlatformError::Unavailable)
            };
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(PlatformError::Unavailable)
}

fn remove_stages(incoming: &Path) {
    let Ok(entries) = fs::read_dir(incoming) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("stage-"))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// List, then unpack, the bytes of the open `archive`. `tar` reads standard
/// input, so it never opens the path the file came from.
fn unpack(tar: &Path, archive: &mut File, stage: &Path) -> PlatformResult<PathBuf> {
    let feed = |archive: &mut File| -> PlatformResult<Stdio> {
        archive
            .seek(SeekFrom::Start(0))
            .map_err(|_| PlatformError::Unavailable)?;
        archive
            .try_clone()
            .map(Stdio::from)
            .map_err(|_| PlatformError::Unavailable)
    };
    let listing = Command::new(tar)
        .args(["-tvzf", "-"])
        .stdin(feed(archive)?)
        .stderr(Stdio::null())
        .output()
        .map_err(|_| PlatformError::Unavailable)?;
    if !listing.status.success() {
        return Err(PlatformError::Unavailable);
    }
    let text = String::from_utf8_lossy(&listing.stdout);
    for line in text.lines() {
        let kind = line.as_bytes().first().copied().unwrap_or(b'?');
        if kind == b'l' || kind == b'h' {
            return Err(PlatformError::Unavailable);
        }
        let name = tar_member_name(line);
        if name.starts_with('/') || name.split('/').any(|part| part == "..") {
            return Err(PlatformError::Unavailable);
        }
    }
    let status = Command::new(tar)
        .args(["-xzf", "-", "-C"])
        .arg(stage)
        .stdin(feed(archive)?)
        .stderr(Stdio::null())
        .status()
        .map_err(|_| PlatformError::Unavailable)?;
    if !status.success() {
        return Err(PlatformError::Unavailable);
    }
    let mut dirs = fs::read_dir(stage)
        .map_err(|_| PlatformError::Unavailable)?
        .collect::<Result<Vec<_>, io::Error>>()
        .map_err(|_| PlatformError::Unavailable)?;
    if dirs.len() != 1 {
        return Err(PlatformError::Unavailable);
    }
    let entry = dirs.pop().unwrap();
    if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
        return Err(PlatformError::Unavailable);
    }
    Ok(entry.path())
}

fn safe_component(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

fn tar_member_name(line: &str) -> &str {
    // `tar -tvzf` prints 5 whitespace fields before the member name:
    // permissions, owner/group, size, date, time.
    let mut rest = line.trim_start();
    for _ in 0..5 {
        let Some(end) = rest.find(char::is_whitespace) else {
            return "";
        };
        rest = rest[end..].trim_start();
    }
    rest
}
