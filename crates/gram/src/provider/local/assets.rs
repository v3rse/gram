//! The local Provider's files: the Qwen3.5-0.8B model and the pinned `llama-server` runtime.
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
    time::Duration,
};

use futures::{StreamExt, stream};
use gram_core::{DownloadError, DownloadOffer, DownloadProgress, DownloadStream};
use reqwest::{Client, Response, Url, redirect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};

use crate::provider::secure_transport;

/// The model's name on the consent card.
pub const MODEL_NAME: &str = "Qwen3.5-0.8B";
const MODEL_FILE: &str = "Qwen3.5-0.8B-Q4_K_M.gguf";
const MODEL_REVISION: &str = "6ab461498e2023f6e3c1baea90a8f0fe38ab64d0";
/// llama.cpp build b12867, Linux x86-64, Vulkan. It runs on the CPU when no Vulkan device exists.
const RUNTIME_BUILD: &str = "b12867";
const SERVER_FILE: &str = "llama-server";
const MANIFEST_FILE: &str = ".gram-runtime.json";
/// Report progress after this many bytes. The consent card redraws once per percent.
const REPORT_EVERY: u64 = 1 << 20;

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
    model_path: PathBuf,
    runtime_dir: PathBuf,
    model: Asset,
    /// A `.tar.gz` whose single top folder holds `llama-server` and its libraries.
    runtime: Asset,
}

impl LocalAssets {
    /// The pinned files, stored under `data` (gram's folder in the user data directory).
    pub fn pinned(data: &Path) -> Self {
        Self::new(
            data.join("rewrite/models")
                .join(&MODEL_REVISION[..12])
                .join(MODEL_FILE),
            data.join("rewrite/runtime")
                .join(format!("llama-{RUNTIME_BUILD}-vulkan")),
            Asset {
                url: format!(
                    "https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF/resolve/{MODEL_REVISION}/{MODEL_FILE}"
                ),
                size: 532_517_120,
                sha256: "bd258782e35f7f458f8aced1adc053e6e92e89bc735ba3be89d38a06121dc517".into(),
            },
            Asset {
                url: format!(
                    "https://github.com/ggml-org/llama.cpp/releases/download/{RUNTIME_BUILD}/llama-{RUNTIME_BUILD}-bin-ubuntu-vulkan-x64.tar.gz"
                ),
                size: 37_437_143,
                sha256: "8877a74ec98c824625453d98d38b559f27c427e86d8e2050cf50b36ebdd1a419".into(),
            },
        )
    }

    /// Files at other places, for tests.
    pub fn new(model_path: PathBuf, runtime_dir: PathBuf, model: Asset, runtime: Asset) -> Self {
        Self {
            model_path,
            runtime_dir,
            model,
            runtime,
        }
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn server_binary(&self) -> PathBuf {
        self.runtime_dir.join(SERVER_FILE)
    }

    fn model_present(&self) -> bool {
        fs::metadata(&self.model_path)
            .is_ok_and(|file| file.is_file() && file.len() == self.model.size)
    }

    fn runtime_present(&self) -> bool {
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
        self.model_present() && self.runtime_present()
    }

    /// Bytes of the model file and the runtime folder. Zero when neither is there.
    pub fn on_disk(&self) -> u64 {
        file_len(&self.model_path) + dir_size(&self.runtime_dir)
    }

    /// Remove the model and the runtime. Missing files are fine.
    pub fn remove(&self) -> io::Result<()> {
        if self.model_path.exists() {
            fs::remove_file(&self.model_path)?;
        }
        if self.runtime_dir.exists() {
            fs::remove_dir_all(&self.runtime_dir)?;
        }
        Ok(())
    }

    /// What is still missing, for the consent card. `None` when everything is installed.
    pub fn offer(&self) -> Option<DownloadOffer> {
        let bytes = self.missing().iter().map(|asset| asset.size).sum();
        (bytes > 0).then(|| DownloadOffer {
            name: MODEL_NAME.into(),
            bytes,
        })
    }

    fn missing(&self) -> Vec<&Asset> {
        let mut missing = Vec::new();
        if !self.runtime_present() {
            missing.push(&self.runtime);
        }
        if !self.model_present() {
            missing.push(&self.model);
        }
        missing
    }

    /// Read the whole model and compare its SHA-256. Blocks while it reads. A model that fails
    /// the check is removed, so the next Rewrite offers the download again.
    pub fn verify_model(&self) -> bool {
        let intact = sha256_file(&self.model_path, self.model.size)
            .is_ok_and(|hash| hash == self.model.sha256);
        if !intact {
            let _ = fs::remove_file(&self.model_path);
        }
        intact
    }

    /// Verify every unpacked runtime file against the runtime manifest's sizes and SHA-256
    /// digests. A runtime that fails the check is removed so the next Rewrite offers it again.
    pub fn verify_runtime(&self) -> bool {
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
        let jobs: VecDeque<Job> = self
            .missing()
            .into_iter()
            .map(|asset| {
                if std::ptr::eq(asset, &self.runtime) {
                    Job::Runtime(asset.clone(), self.runtime_dir.clone())
                } else {
                    Job::Model(asset.clone(), self.model_path.clone())
                }
            })
            .collect();
        let total = jobs.iter().map(|job| job.asset().size).sum();
        let client = download_client();
        let state = Some(Download {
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
    fs::metadata(path)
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
            if path.is_dir() {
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
                finish(active).await?;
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
async fn finish(active: Active) -> Result<(), DownloadError> {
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
            file.persist(&destination)
                .map_err(|_| DownloadError::Failed)?;
        }
        Job::Runtime(_, destination) => install_runtime(file, destination).await?,
    }
    Ok(())
}

/// Unpack the checked archive beside its destination and rename the folder into place, so the
/// runtime folder is either complete or absent.
async fn install_runtime(
    archive: NamedTempFile,
    destination: PathBuf,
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
    match fs::remove_dir_all(&destination) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(DownloadError::Failed),
    }
    fs::rename(staging.path(), &destination).map_err(|_| DownloadError::Failed)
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
