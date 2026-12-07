//! Fetch a GitHub release and hand it to the core, which checks the signature.
//!
//! Downloads stay under gram's data directory. Tests point this at a loopback stub
//! with `GRAM_RELEASES_URL`. Nothing here contacts the network unless that URL,
//! or the default GitHub URL, is asked for.

use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};

use futures::future::{BoxFuture, Either};
use gram_core::{AnnouncedRelease, UpdateFeed};
use reqwest::{Client, Url, redirect};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::provider::secure_transport;

/// The latest public release. Override with `GRAM_RELEASES_URL` in tests.
pub const GITHUB_LATEST: &str = "https://api.github.com/repos/v3rse/gram/releases/latest";

/// The target triple this binary was compiled for (from Cargo's `TARGET`).
pub const CURRENT_TARGET: &str = crate::release_key::BUILD_TARGET;

/// Marker file placed beside the `gram` binary by distro packages (such as the
/// Arch PKGBUILD) so the daemon defers updates to the system package manager.
pub const PACKAGE_MANAGED_MARKER: &str = ".package-managed";

/// Whether the running binary may run the in-app self-updater.
/// Disabled at compile time by `GRAM_DISABLE_SELF_UPDATE=1`, or at runtime when
/// `.package-managed` sits beside the resolved executable.
pub fn self_update_allowed(exe_path: Option<&Path>) -> bool {
    if !crate::release_key::SELF_UPDATE_ENABLED {
        return false;
    }
    !exe_path
        .and_then(Path::parent)
        .is_some_and(|dir| dir.join(PACKAGE_MANAGED_MARKER).exists())
}

/// The release archive suffix for `target`, e.g. `-<target>.tar.gz`.
/// Returns `None` when `target` is not a valid canonical manifest target.
pub fn bundle_suffix(target: &str) -> Option<String> {
    let valid = gram_core::target_name(target).filter(|name| name == target)?;
    Some(format!("-{valid}.tar.gz"))
}

fn is_bundle_for_target(asset_name: &str, suffix: &str) -> bool {
    let Some(version) = asset_name
        .strip_prefix("gram-")
        .and_then(|rest| rest.strip_suffix(suffix))
    else {
        return false;
    };
    gram_core::version_name(version).as_deref() == Some(version)
}

const METADATA_BYTES: usize = 1024 * 1024;
const METADATA_TIME: Duration = Duration::from_secs(15);
const SMALL_ASSET_BYTES: usize = 64 * 1024;
const SMALL_ASSET_TIME: Duration = Duration::from_secs(30);
const ARCHIVE_BYTES: usize = 2 * 1024 * 1024 * 1024;
const ARCHIVE_TIME: Duration = Duration::from_secs(10 * 60);

static DOWNLOADS: AtomicU64 = AtomicU64::new(0);

/// How much of a response the client will keep, and how long it will wait.
#[derive(Clone, Copy)]
struct Budget {
    bytes: usize,
    time: Duration,
}

pub use crate::release_key::{SELF_UPDATE_ENABLED, UPDATE_PUBLIC_KEY, check_signature, public_key};

/// The running add-on is present and is not the version this gram was built with.
pub fn addon_mismatch(running: Option<&str>, expected: &str) -> bool {
    running.is_some_and(|version| version != expected)
}

/// `$XDG_DATA_HOME`, or `~/.local/share`, when resolved to an absolute path.
pub fn data_home() -> Option<PathBuf> {
    crate::host::paths::data_home()
}

/// Reads the latest release's signed manifest and, when the core asks, streams the
/// bundle for this build's target into a private file in `download_dir`.
///
/// Every hop of a production client is HTTPS. Each download is its own file, so
/// a later check cannot replace the bytes an earlier offer still points at. A
/// file lives only while an offer points at it.
#[derive(Clone)]
pub struct ReleaseClient {
    latest_url: String,
    bundle_suffix: String,
    download_dir: PathBuf,
    client: Client,
    loopback: bool,
    metadata: Budget,
    small_asset: Budget,
    archive: Budget,
}

impl ReleaseClient {
    /// `None` when `latest_url` is not HTTPS, the target is invalid, or the client cannot be built.
    pub fn open(latest_url: impl Into<String>, download_dir: PathBuf) -> Option<Self> {
        Self::build(latest_url, download_dir, CURRENT_TARGET, false, None)
    }

    /// Loopback HTTP is allowed. The daemon does not use this; tests do.
    pub fn open_loopback(latest_url: impl Into<String>, download_dir: PathBuf) -> Option<Self> {
        Self::build(latest_url, download_dir, CURRENT_TARGET, true, None)
    }

    /// Loopback HTTP for a caller-specified target triple. Tests use this to verify
    /// multi-platform release asset selection.
    pub fn open_loopback_for_target(
        latest_url: impl Into<String>,
        download_dir: PathBuf,
        target: &str,
    ) -> Option<Self> {
        Self::build(latest_url, download_dir, target, true, None)
    }

    /// A loopback client with the caller's limits, so a test can prove a bound
    /// without transferring a real release.
    pub fn open_loopback_bounded(
        latest_url: impl Into<String>,
        download_dir: PathBuf,
        metadata_bytes: usize,
        metadata_time: Duration,
        asset_bytes: usize,
        asset_time: Duration,
    ) -> Option<Self> {
        Self::build(
            latest_url,
            download_dir,
            CURRENT_TARGET,
            true,
            Some((
                Budget {
                    bytes: metadata_bytes,
                    time: metadata_time,
                },
                Budget {
                    bytes: asset_bytes,
                    time: asset_time,
                },
            )),
        )
    }

    fn build(
        latest_url: impl Into<String>,
        download_dir: PathBuf,
        target: &str,
        loopback: bool,
        limits: Option<(Budget, Budget)>,
    ) -> Option<Self> {
        let bundle_suffix = bundle_suffix(target)?;
        let latest_url = latest_url.into();
        let url = Url::parse(&latest_url).ok()?;
        if !hop_allowed(&url, loopback) {
            return None;
        }
        remove_leftovers(&download_dir);
        let client = Client::builder()
            .user_agent("gram")
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .redirect(redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() >= 5 || !hop_allowed(attempt.url(), loopback) {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .ok()?;
        let (metadata, asset) = limits.unwrap_or((
            Budget {
                bytes: METADATA_BYTES,
                time: METADATA_TIME,
            },
            Budget {
                bytes: ARCHIVE_BYTES,
                time: ARCHIVE_TIME,
            },
        ));
        Some(Self {
            latest_url,
            bundle_suffix,
            download_dir,
            client,
            loopback,
            metadata,
            small_asset: if limits.is_some() {
                asset
            } else {
                Budget {
                    bytes: SMALL_ASSET_BYTES,
                    time: SMALL_ASSET_TIME,
                }
            },
            archive: asset,
        })
    }
}

/// HTTPS, or, for the test client only, plain HTTP to this computer.
fn hop_allowed(url: &Url, loopback: bool) -> bool {
    if url.scheme() == "https" && url.host_str().is_some() {
        return true;
    }
    loopback && url.scheme() == "http" && secure_transport(url)
}

impl UpdateFeed for ReleaseClient {
    fn latest(&self) -> BoxFuture<'static, Option<AnnouncedRelease>> {
        let this = self.clone();
        Box::pin(async move { this.fetch().await.ok() })
    }

    fn download(&self, archive: &str, sha256_hex: &str) -> BoxFuture<'static, Option<PathBuf>> {
        let this = self.clone();
        let archive = archive.to_owned();
        let sha256_hex = sha256_hex.to_owned();
        Box::pin(async move { this.stream_to_file(&archive, &sha256_hex).await.ok() })
    }

    fn discard(&self, artifact: &Path) {
        // Only this client's own files. The path comes from the core, not from the network.
        if artifact.parent() == Some(self.download_dir.as_path())
            && artifact
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(DOWNLOAD_PREFIX))
        {
            let _ = fs::remove_file(artifact);
        }
    }
}

#[derive(Deserialize)]
struct GithubRelease {
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

impl ReleaseClient {
    /// The signed manifest and where the archive is. The archive itself is not fetched.
    async fn fetch(&self) -> Result<AnnouncedRelease, ()> {
        let metadata = self
            .get_limited(&self.latest_url, self.metadata, true)
            .await?;
        let release: GithubRelease = serde_json::from_slice(&metadata).map_err(|_| ())?;
        let bundle = release
            .assets
            .iter()
            .find(|asset| is_bundle_for_target(&asset.name, &self.bundle_suffix))
            .ok_or(())?;
        let find = |name: String| {
            release
                .assets
                .iter()
                .find(|asset| asset.name == name)
                .ok_or(())
        };
        let manifest = find(format!("{}.manifest", bundle.name))?;
        let signature = find(format!("{}.manifest.sig", bundle.name))?;
        Ok(AnnouncedRelease {
            manifest: self
                .get_limited(&manifest.browser_download_url, self.small_asset, false)
                .await?,
            signature: self
                .get_limited(&signature.browser_download_url, self.small_asset, false)
                .await?,
            archive: bundle.browser_download_url.clone(),
        })
    }

    /// Write the response to a private file as it arrives, hashing every chunk.
    /// The file is kept only when the digest is the one the manifest signed.
    async fn stream_to_file(&self, url: &str, sha256_hex: &str) -> Result<PathBuf, ()> {
        let url = Url::parse(url).map_err(|_| ())?;
        if !hop_allowed(&url, self.loopback) {
            return Err(());
        }
        private_dir(&self.download_dir)?;
        let dest = unique_file(&self.download_dir);
        let partial = dest.with_extension("partial");
        let budget = self.archive;
        let request = self.client.get(url);
        let sha256_hex = sha256_hex.to_ascii_lowercase();
        let work = {
            let partial = partial.clone();
            let dest = dest.clone();
            async move {
                let response = request.send().await.map_err(|_| ())?;
                if !response.status().is_success()
                    || response
                        .content_length()
                        .is_some_and(|len| len > budget.bytes as u64)
                {
                    return Err(());
                }
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&partial)
                    .map_err(|_| ())?;
                let mut hasher = Sha256::new();
                let mut total = 0_usize;
                let mut response = response;
                while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
                    total = total.saturating_add(chunk.len());
                    if total > budget.bytes {
                        return Err(());
                    }
                    hasher.update(&chunk);
                    file.write_all(&chunk).map_err(|_| ())?;
                }
                file.sync_all().map_err(|_| ())?;
                if format!("{:x}", hasher.finalize()) != sha256_hex {
                    return Err(());
                }
                fs::set_permissions(&partial, fs::Permissions::from_mode(0o400)).map_err(|_| ())?;
                fs::rename(&partial, &dest).map_err(|_| ())
            }
        };
        let timeout = futures_timer::Delay::new(budget.time);
        let done = matches!(
            futures::future::select(std::pin::pin!(work), timeout).await,
            Either::Left((Ok(()), _))
        );
        if done {
            Ok(dest)
        } else {
            let _ = fs::remove_file(&partial);
            Err(())
        }
    }

    async fn get_limited(
        &self,
        url: &str,
        budget: Budget,
        github_api: bool,
    ) -> Result<Vec<u8>, ()> {
        let url = Url::parse(url).map_err(|_| ())?;
        if !hop_allowed(&url, self.loopback) {
            return Err(());
        }
        let mut request = self.client.get(url);
        if github_api {
            request = request.header("Accept", "application/vnd.github+json");
        }
        let fetch = async move {
            let response = request.send().await.map_err(|_| ())?;
            read_limited(response, budget.bytes).await
        };
        let timeout = futures_timer::Delay::new(budget.time);
        match futures::future::select(std::pin::pin!(fetch), timeout).await {
            Either::Left((Ok(bytes), _)) => Ok(bytes),
            _ => Err(()),
        }
    }
}

const DOWNLOAD_PREFIX: &str = "release-";

/// A directory only this user can read, created if it is missing.
fn private_dir(dir: &Path) -> Result<(), ()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|_| ())?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|_| ())
}

/// Remove downloads an earlier run left behind. No offer survives a restart.
fn remove_leftovers(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(DOWNLOAD_PREFIX))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn unique_file(dir: &Path) -> PathBuf {
    let n = DOWNLOADS.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    dir.join(format!("{DOWNLOAD_PREFIX}{nanos}-{n}"))
}

async fn read_limited(mut response: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, ()> {
    if !response.status().is_success() {
        return Err(());
    }
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Remember that a check happened at `at`, as seconds since the Unix epoch.
pub fn record_check(path: &Path, at: SystemTime) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let secs = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_secs();
    fs::write(path, format!("{secs}\n"))
}

/// The monotonic instant to treat as the last check, or `None` when a check is due.
pub fn restored_check(
    path: &Path,
    now_wall: SystemTime,
    now_mono: std::time::Instant,
) -> Option<std::time::Instant> {
    let text = fs::read_to_string(path).ok()?;
    let secs: u64 = text.trim().parse().ok()?;
    let last = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
    let elapsed = now_wall.duration_since(last).ok()?;
    if elapsed >= gram_core::CHECK_INTERVAL {
        return None;
    }
    now_mono.checked_sub(elapsed)
}
