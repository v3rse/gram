//! Daily update check, signature verification, and install-on-click.
//!
//! The core decides whether a build is trustworthy and whether it is time to look.
//! The platform only installs a build the core has already accepted, and only after
//! the user asks. The bytes themselves come from an [`UpdateFeed`], so this crate
//! does not open a network connection.

use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};

use ed25519_dalek::{Signature, VerifyingKey};
use futures::{FutureExt, future::BoxFuture};
use sha2::{Digest, Sha256};

use crate::{Clock, platform::VerifiedBuild};

/// Separates a gram release signature from a signature over any other file.
/// v2 binds the target platform triple into the signed manifest.
pub const SIGNING_DOMAIN: &str = "gram-release-v2";

/// How long gram waits between update checks.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// What the feed says is the latest published build: a signed manifest and where
/// the archive can be fetched. The core trusts nothing but the manifest, and only
/// after the signature verifies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnouncedRelease {
    /// The text the signature covers. See [`manifest_bytes`].
    pub manifest: Vec<u8>,
    /// The 64-byte ed25519 signature over `manifest`.
    pub signature: Vec<u8>,
    /// Where the feed fetches the archive. Only the feed reads it.
    pub archive: String,
}

/// The version, target platform, and SHA-256 a verified manifest names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    /// Target triple the archive was built for (for example `x86_64-unknown-linux-gnu`).
    pub target: String,
    /// Lowercase hex SHA-256 of the archive.
    pub sha256_hex: String,
}

/// A source of release announcements and archives. The gram binary fetches GitHub; tests use a stub.
pub trait UpdateFeed: Send + Sync {
    fn latest(&self) -> BoxFuture<'static, Option<AnnouncedRelease>>;
    /// Fetch `archive` into a private file while hashing the bytes as they arrive.
    /// Return the file only when the SHA-256 equals `sha256_hex`. A file that
    /// fails the check, or a transfer that fails, leaves nothing behind.
    fn download(&self, archive: &str, sha256_hex: &str) -> BoxFuture<'static, Option<PathBuf>>;
    /// The core no longer offers this download. Remove it.
    fn discard(&self, artifact: &Path);
}

/// What the core tells the Settings window after a check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateReport {
    /// A newer build passed the signature check. It is not installed yet.
    /// The Install click carries both fields back.
    Available { version: String, sha256_hex: String },
    /// A build was published and failed the check. Nothing is offered.
    Rejected,
    /// No newer build, or checking was turned off.
    None,
}

/// Why a build was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseError {
    /// The signature was missing or the wrong length.
    Unsigned,
    /// The signature was not made by the compiled-in key over this manifest.
    BadSignature,
    /// The manifest is signed but is not in the expected canonical form.
    BadManifest,
    /// The manifest is signed for a different target platform.
    WrongTarget,
    /// The file could not be read.
    Unreadable,
}

/// The signed manifest: the domain, the version, the target triple, the hex
/// SHA-256 of the archive, and a newline after each.
///
/// The version and target are part of the signature, so a GitHub tag cannot
/// rename an older archive or substitute a build for another platform.
pub fn manifest_bytes(version: &str, target: &str, sha256_hex: &str) -> Vec<u8> {
    let version = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let target = target.trim().to_ascii_lowercase();
    format!(
        "{SIGNING_DOMAIN}\n{version}\n{target}\n{}\n",
        sha256_hex.trim().to_ascii_lowercase()
    )
    .into_bytes()
}

/// Accept `manifest` only when `signature` is a strict ed25519 signature over
/// exactly those bytes by `public_key`, the bytes are the canonical v2 manifest
/// for one safe version, one target triple, and one SHA-256, and the signed
/// target equals `expected_target`. The signature is checked before anything in
/// `manifest` is parsed or used. Nothing is read from the archive.
pub fn verify_manifest(
    public_key: &[u8; 32],
    expected_target: &str,
    manifest: &[u8],
    signature: &[u8],
) -> Result<Manifest, ReleaseError> {
    verify_signature(public_key, manifest, signature)?;
    let parsed = parse_manifest(manifest)?;
    if parsed.target != expected_target {
        return Err(ReleaseError::WrongTarget);
    }
    Ok(parsed)
}

/// A strict ed25519 signature over `message` by `public_key`. This is the one
/// check the manifest uses. `gram verify-signature` runs it on a fixture, so CI
/// can prove the packaged binary holds the key the release is about to be signed with.
pub fn verify_signature(
    public_key: &[u8; 32],
    message: &[u8],
    signature: &[u8],
) -> Result<(), ReleaseError> {
    if signature.len() != 64 {
        return Err(ReleaseError::Unsigned);
    }
    let key = VerifyingKey::from_bytes(public_key).map_err(|_| ReleaseError::BadSignature)?;
    let signature = Signature::from_slice(signature).map_err(|_| ReleaseError::BadSignature)?;
    key.verify_strict(message, &signature)
        .map_err(|_| ReleaseError::BadSignature)
}

fn parse_manifest(manifest: &[u8]) -> Result<Manifest, ReleaseError> {
    let text = std::str::from_utf8(manifest).map_err(|_| ReleaseError::BadManifest)?;
    let mut lines = text.split('\n');
    let (Some(domain), Some(version), Some(target), Some(sha), Some(""), None) = (
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
        lines.next(),
    ) else {
        return Err(ReleaseError::BadManifest);
    };
    let safe_version = version_name(version).filter(|name| name == version);
    let safe_target = target_name(target).filter(|name| name == target);
    let digest = sha.len() == 64
        && sha
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    match (safe_version, safe_target) {
        (Some(version), Some(target)) if domain == SIGNING_DOMAIN && digest => Ok(Manifest {
            version,
            target,
            sha256_hex: sha.to_owned(),
        }),
        _ => Err(ReleaseError::BadManifest),
    }
}

/// Lowercase hex SHA-256 of the file.
pub fn file_sha256(path: &Path) -> Result<String, ReleaseError> {
    reader_sha256(&mut File::open(path).map_err(|_| ReleaseError::Unreadable)?)
}

/// Lowercase hex SHA-256 of everything `reader` yields. The installer hashes the
/// open file it then hands to `tar`, so no second `open` can see other bytes.
pub fn reader_sha256(reader: &mut impl Read) -> Result<String, ReleaseError> {
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|_| ReleaseError::Unreadable)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// `candidate` is a newer dotted version than `current`. A leading `v` is ignored.
/// Anything that is not a dotted number is not newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (numeric(candidate), numeric(current)) {
        (Some(next), Some(have)) => {
            let width = next.len().max(have.len());
            for index in 0..width {
                let left = next.get(index).copied().unwrap_or(0);
                let right = have.get(index).copied().unwrap_or(0);
                if left != right {
                    return left > right;
                }
            }
            false
        }
        _ => false,
    }
}

fn numeric(version: &str) -> Option<Vec<u64>> {
    let version = version.trim().strip_prefix('v').unwrap_or(version.trim());
    if version.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in version.split('.') {
        let part = part.split('-').next().unwrap_or(part);
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        parts.push(part.parse().ok()?);
    }
    Some(parts)
}

/// A version string that is safe to use as a single path component.
pub fn version_name(version: &str) -> Option<String> {
    let version = version.trim().strip_prefix('v').unwrap_or(version.trim());
    if version.is_empty()
        || version.len() > 64
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
    {
        return None;
    }
    Some(version.to_owned())
}

/// A target platform triple that is safe and canonical in a release manifest
/// (for example `x86_64-unknown-linux-gnu` or `aarch64-apple-darwin`).
pub fn target_name(target: &str) -> Option<String> {
    let target = target.trim();
    let first = *target.as_bytes().first()?;
    if target.len() > 64
        || !(first.is_ascii_lowercase() || first.is_ascii_digit())
        || !target
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(target.to_owned())
}

pub(crate) enum CheckResult {
    Available(VerifiedBuild),
    /// The offer is the one already held. Nothing to download.
    Unchanged,
    Rejected,
    UpToDate,
    /// The feed was unreachable or its download failed. The old offer is not kept:
    /// a build the latest check could not confirm is not one to install.
    Failed,
}

pub(crate) struct UpdateRun {
    current: String,
    target: String,
    key: [u8; 32],
    feed: Option<Arc<dyn UpdateFeed>>,
    report: Option<Box<dyn FnMut(UpdateReport) + Send>>,
    offered: Option<VerifiedBuild>,
    enabled: bool,
    last_check: Option<Instant>,
    on_checked: Option<Box<dyn Fn() + Send>>,
    inflight: Option<BoxFuture<'static, CheckResult>>,
    wait: Option<BoxFuture<'static, ()>>,
}

impl UpdateRun {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        current: impl Into<String>,
        target: impl Into<String>,
        key: [u8; 32],
        feed: Arc<dyn UpdateFeed>,
        report: Option<Box<dyn FnMut(UpdateReport) + Send>>,
        enabled: bool,
        last_check: Option<Instant>,
        on_checked: Option<Box<dyn Fn() + Send>>,
    ) -> Self {
        Self {
            current: current.into(),
            target: target.into(),
            key,
            feed: Some(feed),
            report,
            offered: None,
            enabled,
            last_check,
            on_checked,
            inflight: None,
            wait: None,
        }
    }

    pub(crate) fn disabled() -> Self {
        Self {
            current: String::new(),
            target: String::new(),
            key: [0; 32],
            feed: None,
            report: None,
            offered: None,
            enabled: false,
            last_check: None,
            on_checked: None,
            inflight: None,
            wait: None,
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        if enabled == self.enabled {
            return;
        }
        self.inflight = None;
        self.wait = None;
        // The last check stays. Turning the toggle off and on does not start a new day.
        if !enabled && self.offered.is_some() {
            self.replace_offer(None);
            self.tell(UpdateReport::None);
        }
        self.enabled = enabled;
    }

    /// The offer, when the click names exactly the version and SHA-256 Settings showed.
    pub(crate) fn take_for_install(
        &mut self,
        version: &str,
        sha256_hex: &str,
    ) -> Option<VerifiedBuild> {
        let matches = self
            .offered
            .as_ref()
            .is_some_and(|build| build.version == version && build.sha256_hex == sha256_hex);
        (self.enabled && matches)
            .then(|| self.offered.take())
            .flatten()
    }

    pub(crate) fn restore(&mut self, build: VerifiedBuild) {
        self.offered = Some(build);
    }

    /// The build was installed. Its download is no longer needed.
    pub(crate) fn installed(&mut self, build: &VerifiedBuild) {
        if let Some(feed) = &self.feed {
            feed.discard(&build.artifact);
        }
        self.tell(UpdateReport::None);
    }

    /// Tell Settings what is offered now, after it showed something else.
    pub(crate) fn retell(&mut self) {
        let report = match &self.offered {
            Some(build) => UpdateReport::Available {
                version: build.version.clone(),
                sha256_hex: build.sha256_hex.clone(),
            },
            None => UpdateReport::None,
        };
        self.tell(report);
    }

    fn replace_offer(&mut self, next: Option<VerifiedBuild>) {
        let old = std::mem::replace(&mut self.offered, next);
        if let (Some(old), Some(feed)) = (old, &self.feed)
            && self
                .offered
                .as_ref()
                .is_none_or(|kept| kept.artifact != old.artifact)
        {
            feed.discard(&old.artifact);
        }
    }

    pub(crate) fn tell(&mut self, report: UpdateReport) {
        if let Some(callback) = &mut self.report {
            callback(report);
        }
    }

    pub(crate) fn poll(&mut self, clock: &impl Clock, cx: &mut Context<'_>) -> Poll<CheckResult> {
        loop {
            if !self.enabled || self.feed.is_none() {
                self.inflight = None;
                self.wait = None;
                return Poll::Pending;
            }
            if self.inflight.is_some() {
                let mut flight = self.inflight.take().expect("checked above");
                match flight.as_mut().poll(cx) {
                    Poll::Ready(result) => {
                        self.arm(clock);
                        return Poll::Ready(result);
                    }
                    Poll::Pending => {
                        self.inflight = Some(flight);
                        return Poll::Pending;
                    }
                }
            }
            let now = clock.now();
            let due = self
                .last_check
                .is_none_or(|last| now >= last + CHECK_INTERVAL);
            if due {
                self.last_check = Some(now);
                if let Some(hook) = &self.on_checked {
                    hook();
                }
                self.wait = None;
                self.inflight = Some(self.spawn());
                continue;
            }
            if self.wait.is_none() {
                let deadline =
                    self.last_check.expect("a check that is not due has a time") + CHECK_INTERVAL;
                self.wait = Some(clock.notify_at(deadline));
            }
            if let Some(wait) = &mut self.wait {
                match wait.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        self.wait = None;
                        self.last_check = None;
                        continue;
                    }
                    Poll::Pending => return Poll::Pending,
                }
            }
            return Poll::Pending;
        }
    }

    fn arm(&mut self, clock: &impl Clock) {
        let Some(last) = self.last_check else {
            return;
        };
        self.wait = Some(clock.notify_at(last + CHECK_INTERVAL));
    }

    fn spawn(&self) -> BoxFuture<'static, CheckResult> {
        let feed = self.feed.clone().expect("spawn only runs with a feed");
        let key = self.key;
        let current = self.current.clone();
        let target = self.target.clone();
        let held = self
            .offered
            .as_ref()
            .map(|build| (build.version.clone(), build.sha256_hex.clone()));
        async move {
            let Some(release) = feed.latest().await else {
                return CheckResult::Failed;
            };
            // The manifest signature and target platform are checked before anything
            // large is fetched. The version, target, and SHA-256 come from it and
            // from nowhere else.
            let Ok(manifest) =
                verify_manifest(&key, &target, &release.manifest, &release.signature)
            else {
                return CheckResult::Rejected;
            };
            if !is_newer(&manifest.version, &current) {
                return CheckResult::UpToDate;
            }
            if held.is_some_and(|(version, sha)| {
                version == manifest.version && sha == manifest.sha256_hex
            }) {
                return CheckResult::Unchanged;
            }
            match feed.download(&release.archive, &manifest.sha256_hex).await {
                Some(artifact) => CheckResult::Available(VerifiedBuild {
                    version: manifest.version,
                    target: manifest.target,
                    artifact,
                    sha256_hex: manifest.sha256_hex,
                }),
                None => CheckResult::Failed,
            }
        }
        .boxed()
    }
}

/// Remember a finished check and the build it accepted, if it accepted one.
pub(crate) fn note(run: &mut UpdateRun, result: CheckResult) {
    match result {
        CheckResult::Available(build) => {
            let report = UpdateReport::Available {
                version: build.version.clone(),
                sha256_hex: build.sha256_hex.clone(),
            };
            run.replace_offer(Some(build));
            run.tell(report);
        }
        CheckResult::Unchanged => {}
        CheckResult::Rejected => {
            run.replace_offer(None);
            run.tell(UpdateReport::Rejected);
        }
        CheckResult::UpToDate | CheckResult::Failed => {
            run.replace_offer(None);
            run.tell(UpdateReport::None);
        }
    }
}
