//! The local Provider's files: the Qwen3.5 catalog and the pinned `llama-server` runtime.
//!
//! Both are fetched only after the user agrees on the consent card. Each file is staged in a
//! temporary file beside its final place, checked against its pinned size and SHA-256, and only
//! then moved into place. A cancelled or failed download leaves no partial file behind.
//! Large files never go in git (see `docs/rewrite.md`).

use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

use futures::{StreamExt, stream};
use gram_core::{DownloadError, DownloadOffer, DownloadProgress, DownloadStream, LocalModelTier};
use reqwest::{Client, Response, Url, redirect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};

use super::download::Transfer;
use crate::provider::secure_transport;

#[derive(Clone, Debug)]
struct ModelFile {
    tier: LocalModelTier,
    path: PathBuf,
    asset: Asset,
}

impl ModelFile {
    fn pinned(data: &Path, tier: LocalModelTier) -> Self {
        let (revision, size, sha256) = match tier {
            LocalModelTier::Fast => (
                "6ab461498e2023f6e3c1baea90a8f0fe38ab64d0",
                532_517_120,
                "bd258782e35f7f458f8aced1adc053e6e92e89bc735ba3be89d38a06121dc517",
            ),
            LocalModelTier::Balanced => (
                "f6d5376be1edb4d416d56da11e5397a961aca8ae",
                1_280_835_840,
                "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
            ),
            LocalModelTier::Accurate => (
                "e87f176479d0855a907a41277aca2f8ee7a09523",
                2_740_937_888,
                "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
            ),
        };
        let name = tier.model_name();
        let file = format!("{name}-Q4_K_M.gguf");
        Self {
            tier,
            path: data
                .join("rewrite/models")
                .join(&revision[..12])
                .join(&file),
            asset: Asset {
                url: format!(
                    "https://huggingface.co/unsloth/{name}-GGUF/resolve/{revision}/{file}"
                ),
                size,
                sha256: sha256.into(),
            },
        }
    }

    fn present(&self) -> bool {
        fs::symlink_metadata(&self.path)
            .is_ok_and(|file| file.is_file() && file.len() == self.asset.size)
    }
}

const SERVER_FILE: &str = "llama-server";
const MANIFEST_FILE: &str = ".gram-runtime.json";
/// Report progress after this many bytes. The consent card redraws once per percent.
const REPORT_EVERY: u64 = 1 << 20;

struct RuntimePin {
    dir_name: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

struct TargetRuntimePin {
    target: &'static str,
    runtime: RuntimePin,
}

const TARGET_RUNTIMES: &[TargetRuntimePin] = &[
    TargetRuntimePin {
        target: "x86_64-unknown-linux-gnu",
        runtime: RuntimePin {
            dir_name: "llama-b12867-vulkan",
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b12867/llama-b12867-bin-ubuntu-vulkan-x64.tar.gz",
            size: 37_437_143,
            sha256: "8877a74ec98c824625453d98d38b559f27c427e86d8e2050cf50b36ebdd1a419",
        },
    },
    TargetRuntimePin {
        target: "aarch64-apple-darwin",
        runtime: RuntimePin {
            dir_name: "llama-b12867-macos-arm64",
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b12867/llama-b12867-bin-macos-arm64.tar.gz",
            size: 16_968_447,
            sha256: "86770616da1c5b9057890adb6d47f101eac06bca20303e00bb24fb23b03393c2",
        },
    },
];

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RuntimeManifest {
    files: BTreeMap<String, ManifestFile>,
    #[serde(default)]
    symlinks: BTreeMap<String, String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ManifestFile {
    size: u64,
    sha256: String,
}

/// One file to fetch.
#[derive(Clone, Debug)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    /// Lowercase hex SHA-256 of the file as served.
    pub sha256: String,
}

#[derive(Clone, Debug)]
pub struct LocalAssets {
    models: Arc<[ModelFile]>,
    selected: usize,
    runtime_dir: PathBuf,
    /// A `.tar.gz` whose single top folder holds `llama-server` and its libraries.
    /// `None` when the current target has no pinned runtime yet (fails closed).
    runtime: Option<Asset>,
    pin_error: Option<String>,
}

impl LocalAssets {
    fn catalog(data: &Path) -> Arc<[ModelFile]> {
        LocalModelTier::ALL
            .map(|tier| ModelFile::pinned(data, tier))
            .into()
    }

    fn model(&self) -> &ModelFile {
        &self.models[self.selected]
    }

    pub fn tier(&self) -> LocalModelTier {
        self.model().tier
    }

    pub(super) fn select(&mut self, tier: LocalModelTier) -> bool {
        let Some(index) = self.models.iter().position(|file| file.tier == tier) else {
            return false;
        };
        self.selected = index;
        true
    }

    pub fn ready_models(&self) -> Vec<LocalModelTier> {
        if !self.runtime_present() {
            return Vec::new();
        }
        self.models
            .iter()
            .filter(|file| file.present())
            .map(|file| file.tier)
            .collect()
    }

    /// Resolve the pinned files for `target` under `data`, failing closed when unpinned.
    pub fn pinned_for_target(target: &str, data: &Path) -> Result<Self, String> {
        let runtime_pin = match TARGET_RUNTIMES.iter().find(|entry| entry.target == target) {
            Some(entry) => &entry.runtime,
            None => {
                return Err(format!(
                    "No local Rewrite runtime pin is configured for target {target}"
                ));
            }
        };
        Ok(Self {
            models: Self::catalog(data),
            selected: 0,
            runtime_dir: data.join("rewrite/runtime").join(runtime_pin.dir_name),
            runtime: Some(Asset {
                url: runtime_pin.url.into(),
                size: runtime_pin.size,
                sha256: runtime_pin.sha256.into(),
            }),
            pin_error: None,
        })
    }

    /// Resolve the pinned files for the current build target under `data`, failing closed when
    /// unpinned.
    pub fn try_pinned(data: &Path) -> Result<Self, String> {
        Self::pinned_for_target(crate::release_key::BUILD_TARGET, data)
    }

    /// The pinned files, stored under `data` (gram's folder in the user data directory).
    /// When the current target has no pinned runtime yet, this returns a fail-closed instance
    /// whose [`Self::pin_error`] explains why and that never offers or downloads unpinned files.
    pub fn pinned(data: &Path) -> Self {
        Self::try_pinned(data).unwrap_or_else(|error| Self {
            models: Self::catalog(data),
            selected: 0,
            runtime_dir: data.join("rewrite/runtime/unpinned"),
            runtime: None,
            pin_error: Some(error),
        })
    }

    /// Files at other places, for tests.
    pub fn new(model_path: PathBuf, runtime_dir: PathBuf, model: Asset, runtime: Asset) -> Self {
        Self {
            models: Arc::new([ModelFile {
                tier: LocalModelTier::Fast,
                path: model_path,
                asset: model,
            }]),
            selected: 0,
            runtime_dir,
            runtime: Some(runtime),
            pin_error: None,
        }
    }

    /// Add a tier to a fixture with its own local server and small test files.
    pub fn with_model(mut self, tier: LocalModelTier, path: PathBuf, asset: Asset) -> Self {
        let mut files = self.models.to_vec();
        files.push(ModelFile { tier, path, asset });
        self.models = files.into();
        self
    }

    /// Non-empty when this target has no pinned local runtime yet.
    pub fn pin_error(&self) -> Option<&str> {
        self.pin_error.as_deref()
    }

    pub fn model_path(&self) -> &Path {
        &self.model().path
    }

    pub fn server_binary(&self) -> PathBuf {
        self.runtime_dir.join(SERVER_FILE)
    }

    fn runtime_present(&self) -> bool {
        if self.runtime.is_none() {
            return false;
        }
        let Some(manifest) = read_manifest(&self.runtime_dir) else {
            return false;
        };
        manifest.files.contains_key(SERVER_FILE)
            && self.server_binary().is_file()
            && verify_manifest_quick(&self.runtime_dir, &manifest)
    }

    /// Both files are in place. A quick check: it checks manifest entries and file sizes
    /// without reading file contents.
    pub fn installed(&self) -> bool {
        self.runtime.is_some() && self.model().present() && self.runtime_present()
    }

    /// Bytes of all catalog files and the shared runtime. Zero when neither is there.
    pub fn on_disk(&self) -> u64 {
        self.models
            .iter()
            .map(|model| file_len(&model.path))
            .sum::<u64>()
            + dir_size(&self.runtime_dir)
    }

    /// Delete only known model files. Keep unrelated files under models/.
    pub fn remove(&self) -> io::Result<()> {
        for model in self.models.iter() {
            match fs::remove_file(&model.path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        if self.runtime_dir.exists() {
            fs::remove_dir_all(&self.runtime_dir)?;
        }
        Ok(())
    }

    /// What is still missing, for the consent card. `None` when everything is installed or when
    /// this target has no pinned runtime.
    pub fn offer(&self) -> Option<DownloadOffer> {
        let bytes: u64 = self.missing_jobs().iter().map(|job| job.asset().size).sum();
        (bytes > 0).then(|| DownloadOffer {
            name: self.tier().model_name().into(),
            bytes,
        })
    }

    fn missing_jobs(&self) -> Vec<Job> {
        let Some(runtime) = &self.runtime else {
            return Vec::new();
        };
        let mut missing = Vec::new();
        if !self.runtime_present() {
            missing.push(Job::Runtime(runtime.clone(), self.runtime_dir.clone()));
        }
        if !self.model().present() {
            missing.push(Job::Model(
                self.model().asset.clone(),
                self.model().path.clone(),
            ));
        }
        missing
    }

    /// Read the whole model and compare its SHA-256. Blocks while it reads. A model that fails
    /// the check is removed, so the next Rewrite offers the download again.
    pub fn verify_model(&self) -> bool {
        let intact = sha256_file(self.model_path(), self.model().asset.size)
            .is_ok_and(|hash| hash == self.model().asset.sha256);
        if !intact {
            let _ = fs::remove_file(self.model_path());
        }
        intact
    }

    /// Verify every unpacked runtime file against the runtime manifest's sizes and SHA-256
    /// digests. A runtime that fails the check is removed so the next Rewrite offers it again.
    pub fn verify_runtime(&self) -> bool {
        if self.runtime.is_none() {
            return false;
        }
        let intact = read_manifest(&self.runtime_dir).is_some_and(|manifest| {
            manifest.files.contains_key(SERVER_FILE)
                && verify_manifest_full(&self.runtime_dir, &manifest)
        });
        if !intact {
            let _ = fs::remove_dir_all(&self.runtime_dir);
        }
        intact
    }

    /// Record a manifest for an unpacked runtime directory (used by tests staging fake runtimes).
    pub fn write_runtime_manifest(runtime_dir: &Path) -> io::Result<()> {
        let manifest = build_manifest(runtime_dir)?;
        let encoded = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
        fs::write(runtime_dir.join(MANIFEST_FILE), encoded)
    }

    /// Fetch whatever is missing. Progress counts bytes of all missing files together. The
    /// stream ends without an error once every file is in place and checked. Dropping it
    /// cancels the transfer and removes the partial file.
    pub fn download(&self) -> DownloadStream<'static> {
        self.download_for(Transfer::default())
    }

    pub(super) fn download_for(&self, transfer: Transfer) -> DownloadStream<'static> {
        if self.runtime.is_none() {
            return stream::iter([Err(DownloadError::Failed)]).boxed();
        }
        let jobs: VecDeque<Job> = self.missing_jobs().into();
        let total = jobs.iter().map(|job| job.asset().size).sum();
        let client = download_client();
        let state = Some(Download {
            transfer,
            client,
            jobs,
            active: None,
            done: 0,
            reported: 0,
            total,
        });
        stream::unfold(state, |state| async move {
            let mut download = state?;
            match download.advance().await {
                Ok(Some(progress)) => Some((Ok(progress), Some(download))),
                Ok(None) => None,
                Err(error) => Some((Err(error), None)),
            }
        })
        .boxed()
    }
}

fn file_len(path: &Path) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .unwrap_or(0)
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                dir_size(&path)
            } else {
                entry.metadata().map(|meta| meta.len()).unwrap_or(0)
            }
        })
        .sum()
}

enum Job {
    Model(Asset, PathBuf),
    Runtime(Asset, PathBuf),
}

impl Job {
    fn asset(&self) -> &Asset {
        match self {
            Self::Model(asset, _) | Self::Runtime(asset, _) => asset,
        }
    }

    fn destination(&self) -> &Path {
        match self {
            Self::Model(_, path) | Self::Runtime(_, path) => path,
        }
    }
}

struct Active {
    job: Job,
    response: Response,
    file: NamedTempFile,
    digest: Sha256,
    received: u64,
}

struct Download {
    transfer: Transfer,
    client: Result<Client, DownloadError>,
    jobs: VecDeque<Job>,
    active: Option<Active>,
    done: u64,
    reported: u64,
    total: u64,
}

impl Download {
    fn progress(&self) -> DownloadProgress {
        DownloadProgress {
            done: self.done,
            total: self.total,
        }
    }

    /// Run until there is progress to report, or `None` when every file is installed.
    async fn advance(&mut self) -> Result<Option<DownloadProgress>, DownloadError> {
        loop {
            let Some(active) = &mut self.active else {
                let Some(job) = self.jobs.pop_front() else {
                    return Ok(None);
                };
                self.active = Some(self.begin(job).await?);
                continue;
            };
            let chunk = active
                .response
                .chunk()
                .await
                .map_err(|_| DownloadError::Failed)?;
            let Some(chunk) = chunk else {
                let active = self.active.take().unwrap();
                finish(active, &self.transfer).await?;
                self.reported = self.done;
                return Ok(Some(self.progress()));
            };
            active.received += chunk.len() as u64;
            if active.received > active.job.asset().size {
                // More than the pinned size: it is not the pinned file.
                return Err(DownloadError::Mismatch);
            }
            active.digest.update(&chunk);
            active
                .file
                .write_all(&chunk)
                .map_err(|_| DownloadError::Failed)?;
            self.done += chunk.len() as u64;
            if self.done - self.reported >= REPORT_EVERY {
                self.reported = self.done;
                return Ok(Some(self.progress()));
            }
        }
    }

    async fn begin(&self, job: Job) -> Result<Active, DownloadError> {
        let client = self.client.clone()?;
        let url = Url::parse(&job.asset().url).map_err(|_| DownloadError::Failed)?;
        if !secure_transport(&url) {
            return Err(DownloadError::Failed);
        }
        // Staged beside the destination so the final move is a rename on one filesystem.
        let staging_folder = job
            .destination()
            .parent()
            .ok_or(DownloadError::Failed)?
            .to_owned();
        let file = fs::create_dir_all(&staging_folder)
            .and_then(|()| NamedTempFile::new_in(&staging_folder))
            .map_err(|_| DownloadError::Failed)?;
        let response = client
            .get(url)
            .send()
            .await
            .and_then(Response::error_for_status)
            .map_err(|_| DownloadError::Failed)?;
        Ok(Active {
            job,
            response,
            file,
            digest: Sha256::new(),
            received: 0,
        })
    }
}

/// Check the finished transfer, then put it in its place.
async fn finish(active: Active, transfer: &Transfer) -> Result<(), DownloadError> {
    let Active {
        job,
        file,
        digest,
        received,
        ..
    } = active;
    let asset = job.asset();
    if received != asset.size || format!("{:x}", digest.finalize()) != asset.sha256 {
        return Err(DownloadError::Mismatch);
    }
    match job {
        Job::Model(_, destination) => {
            transfer.publish(|| file.persist(destination).map(drop).map_err(|e| e.error))?;
        }
        Job::Runtime(_, destination) => install_runtime(file, destination, transfer).await?,
    }
    Ok(())
}

/// Unpack the checked archive beside its destination and rename the folder into place, so the
/// runtime folder is either complete or absent.
async fn install_runtime(
    archive: NamedTempFile,
    destination: PathBuf,
    transfer: &Transfer,
) -> Result<(), DownloadError> {
    let parent = destination
        .parent()
        .ok_or(DownloadError::Failed)?
        .to_owned();
    let staging = tokio::task::spawn_blocking(move || -> io::Result<TempDir> {
        let staging = TempDir::new_in(&parent)?;
        let status = Command::new("tar")
            .arg("-xzf")
            .arg(archive.path())
            .arg("-C")
            .arg(staging.path())
            .arg("--strip-components=1")
            .stdin(Stdio::null())
            .status()?;
        if !status.success() || !staging.path().join(SERVER_FILE).is_file() {
            return Err(io::Error::other("the runtime archive is not usable"));
        }
        LocalAssets::write_runtime_manifest(staging.path())?;
        Ok(staging)
    })
    .await
    .map_err(|_| DownloadError::Failed)?
    .map_err(|_| DownloadError::Failed)?;
    transfer.publish(|| {
        match fs::remove_dir_all(&destination) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(staging.path(), &destination)
    })
}

/// HTTPS only (or loopback for tests), at most five redirects, and no hang on a dead
/// connection. It follows the system proxy settings.
fn download_client() -> Result<Client, DownloadError> {
    Client::builder()
        .user_agent("gram")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !secure_transport(attempt.url()) {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| DownloadError::Failed)
}

fn sha256_file(path: &Path, expected_size: u64) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != expected_size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "size mismatch"));
    }
    let mut digest = Sha256::new();
    io::copy(&mut (&mut file).take(expected_size + 1), &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn safe_symlink_target(rel_link: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth: isize = rel_link
        .parent()
        .map_or(0, |p| p.components().count() as isize);
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

fn build_manifest(runtime_dir: &Path) -> io::Result<RuntimeManifest> {
    let mut files = BTreeMap::new();
    let mut symlinks = BTreeMap::new();
    collect_dir_entries(runtime_dir, runtime_dir, &mut files, &mut symlinks)?;
    if !files.contains_key(SERVER_FILE) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "missing llama-server",
        ));
    }
    Ok(RuntimeManifest { files, symlinks })
}

fn collect_dir_entries(
    root: &Path,
    dir: &Path,
    files: &mut BTreeMap<String, ManifestFile>,
    symlinks: &mut BTreeMap<String, String>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|_| io::Error::other("path outside runtime root"))?;
        if rel == Path::new(MANIFEST_FILE) {
            continue;
        }
        let key = rel
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 runtime path"))?
            .to_owned();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&path)?;
            if !safe_symlink_target(rel, &target) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsafe runtime symlink",
                ));
            }
            let target_str = target.to_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 symlink target")
            })?;
            symlinks.insert(key, target_str.to_owned());
        } else if meta.is_dir() {
            collect_dir_entries(root, &path, files, symlinks)?;
        } else if meta.is_file() {
            let size = meta.len();
            let sha256 = sha256_file(&path, size)?;
            files.insert(key, ManifestFile { size, sha256 });
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported entry in runtime dir",
            ));
        }
    }
    Ok(())
}

fn read_manifest(runtime_dir: &Path) -> Option<RuntimeManifest> {
    let bytes = fs::read(runtime_dir.join(MANIFEST_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn verify_manifest_quick(runtime_dir: &Path, manifest: &RuntimeManifest) -> bool {
    manifest.files.iter().all(|(rel, expected)| {
        fs::symlink_metadata(runtime_dir.join(rel))
            .is_ok_and(|meta| meta.is_file() && meta.len() == expected.size)
    }) && manifest.symlinks.iter().all(|(rel, expected)| {
        fs::symlink_metadata(runtime_dir.join(rel)).is_ok_and(|meta| meta.file_type().is_symlink())
            && fs::read_link(runtime_dir.join(rel))
                .ok()
                .and_then(|target| target.to_str().map(str::to_owned))
                .as_deref()
                == Some(expected.as_str())
    })
}

fn verify_manifest_full(runtime_dir: &Path, manifest: &RuntimeManifest) -> bool {
    build_manifest(runtime_dir).is_ok_and(|actual| actual == *manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_pins_match_the_apache_q4_k_m_files_and_share_one_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let mut assets =
            LocalAssets::pinned_for_target("x86_64-unknown-linux-gnu", dir.path()).unwrap();
        for (tier, name, revision, size, hash) in [
            (
                LocalModelTier::Fast,
                "Qwen3.5-0.8B",
                "6ab461498e2023f6e3c1baea90a8f0fe38ab64d0",
                532_517_120,
                "bd258782e35f7f458f8aced1adc053e6e92e89bc735ba3be89d38a06121dc517",
            ),
            (
                LocalModelTier::Balanced,
                "Qwen3.5-2B",
                "f6d5376be1edb4d416d56da11e5397a961aca8ae",
                1_280_835_840,
                "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
            ),
            (
                LocalModelTier::Accurate,
                "Qwen3.5-4B",
                "e87f176479d0855a907a41277aca2f8ee7a09523",
                2_740_937_888,
                "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
            ),
        ] {
            assert!(assets.select(tier));
            let file = format!("{name}-Q4_K_M.gguf");
            let path = dir
                .path()
                .join("rewrite/models")
                .join(&revision[..12])
                .join(&file);
            assert_eq!(assets.model_path(), path);
            let model = &assets.model().asset;
            assert_eq!(
                model.url,
                format!("https://huggingface.co/unsloth/{name}-GGUF/resolve/{revision}/{file}")
            );
            assert_eq!(model.size, size);
            assert_eq!(model.sha256, hash);
            let offer = assets.offer().unwrap();
            assert_eq!(offer.name, name);
            assert_eq!(offer.bytes, size + 37_437_143);
            assert_eq!(
                assets.server_binary(),
                dir.path()
                    .join("rewrite/runtime/llama-b12867-vulkan/llama-server")
            );
        }
    }

    #[test]
    fn checksum_failure_removes_only_the_selected_tier_and_offers_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut assets =
            LocalAssets::pinned_for_target("aarch64-apple-darwin", dir.path()).unwrap();
        fs::create_dir_all(&assets.runtime_dir).unwrap();
        fs::write(assets.server_binary(), "runtime").unwrap();
        LocalAssets::write_runtime_manifest(&assets.runtime_dir).unwrap();
        for file in Arc::make_mut(&mut assets.models) {
            fs::create_dir_all(file.path.parent().unwrap()).unwrap();
            let bytes = file.tier.id().as_bytes();
            file.asset.size = bytes.len() as u64;
            file.asset.sha256 = format!("{:x}", Sha256::digest(bytes));
            fs::write(&file.path, bytes).unwrap();
        }
        for tier in LocalModelTier::ALL {
            assert!(assets.select(tier));
            assert!(assets.installed() && assets.verify_model());
            assert!(assets.offer().is_none());
            fs::write(assets.model_path(), vec![0; tier.id().len()]).unwrap();
            assert!(!assets.verify_model());
            assert!(!assets.model_path().exists());
            assert_eq!(assets.ready_models().len(), 2);
            let offer = assets.offer().unwrap();
            assert_eq!(offer.name, tier.model_name());
            assert_eq!(offer.bytes, tier.id().len() as u64);
            fs::write(assets.model_path(), tier.id()).unwrap();
        }
    }

    #[test]
    fn pinned_for_target_resolves_linux_and_macos_and_rejects_unknown_targets() {
        let dir = tempfile::tempdir().unwrap();
        let linux = LocalAssets::pinned_for_target("x86_64-unknown-linux-gnu", dir.path())
            .expect("Linux x86-64 local runtime must be pinned");
        assert!(linux.pin_error().is_none());
        assert_eq!(
            linux.server_binary(),
            dir.path()
                .join("rewrite/runtime/llama-b12867-vulkan/llama-server")
        );
        let offer = linux.offer().expect("Linux offers pinned download");
        assert_eq!(offer.bytes, 532_517_120 + 37_437_143);

        let macos = LocalAssets::pinned_for_target("aarch64-apple-darwin", dir.path()).unwrap();
        assert_eq!(
            macos.server_binary(),
            dir.path()
                .join("rewrite/runtime/llama-b12867-macos-arm64/llama-server")
        );
        assert_eq!(macos.offer().unwrap().bytes, 532_517_120 + 16_968_447);

        let unknown = LocalAssets::pinned_for_target("riscv64gc-unknown-linux-gnu", dir.path())
            .expect_err("unknown target must fail closed");
        assert!(unknown.contains("riscv64gc-unknown-linux-gnu"), "{unknown}");
    }

    #[tokio::test]
    async fn unpinned_local_assets_fail_closed_without_offering_or_downloading() {
        let dir = tempfile::tempdir().unwrap();
        let unpinned = LocalAssets {
            models: LocalAssets::catalog(dir.path()),
            selected: 0,
            runtime_dir: dir.path().join("rewrite/runtime/unpinned"),
            runtime: None,
            pin_error: Some("unpinned for test".into()),
        };
        assert_eq!(unpinned.pin_error(), Some("unpinned for test"));
        assert!(!unpinned.installed());
        assert_eq!(unpinned.offer(), None);
        assert!(!unpinned.verify_runtime());
        let events: Vec<_> = unpinned.download().collect().await;
        assert_eq!(events, [Err(DownloadError::Failed)]);
        let hub = super::super::download::DownloadHub::default();
        let hub_events: Vec<_> = hub.stream(&unpinned).collect().await;
        assert_eq!(hub_events, [Err(DownloadError::Failed)]);
        assert!(!dir.path().join("rewrite").exists());
    }
}
