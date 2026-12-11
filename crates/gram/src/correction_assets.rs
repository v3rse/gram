use std::{
    env,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

use gram_core::{CorrectionPipeline, engines::proofbird::Proofbird};
use gram_spelling::SpellingCorrector;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

const REVISION: &str = "1b999f25dd798388efa517dd0ab7c8746b90b75c";
const METADATA: [Asset; 3] = [
    Asset {
        name: "config.json",
        size: 31_089,
        sha256: "4d9c202b274e63a583bdb0911f36e59efdbe3ac46ac3b6508eb174221f37b9e7",
    },
    Asset {
        name: "tokenizer.json",
        size: 668_923,
        sha256: "343989712a36cd8b253efeaf8baf6a08b9d2583f78e395e83832e8ee9f8d8ee1",
    },
    Asset {
        name: "verb-form-vocab.txt",
        size: 4_390_076,
        sha256: "5906804ec8a1acd8cbfc2918522bf429ce5edded8bbc46ffc2be861d280d3abf",
    },
];
const WEIGHTS: Asset = Asset {
    name: "model.per-tensor.onnx",
    size: 109_339_023,
    sha256: "5526337897d5a46a24843f72044354441f78a0f183fecbb9e9bbcd3b40e64bf5",
};
const RUNTIME: Asset = Asset {
    name: "libonnxruntime.so.1.32.0",
    size: 34_824_680,
    sha256: "6c1585d1bbf45b0712ea4a21b705c5fcb4ba04ff2e30f1fbf81a49faf658638f",
};

/// The size and change time of each asset file, so a check can tell whether the files changed
/// since it last hashed them.
pub type AssetStamp = Vec<Result<(u64, SystemTime), io::ErrorKind>>;

/// Locations of the persistent Correction model and this build's native runtime.
pub struct CorrectionAssets {
    model: PathBuf,
    runtime: PathBuf,
}

impl CorrectionAssets {
    pub fn for_installation() -> Result<Self, String> {
        let data = crate::host::paths::data_home()
            .ok_or("Cannot locate Correction assets: set HOME or XDG_DATA_HOME")?;
        let binary = env::current_exe()
            .map_err(|error| format!("Cannot locate the gram executable: {error}"))?;
        // On Linux current_exe resolves the install symlink to the running version.
        let runtime = binary.with_file_name("lib").join(RUNTIME.name);
        Ok(Self {
            model: data.join("gram/corrections/proofbird").join(REVISION),
            runtime,
        })
    }

    fn files(&self) -> impl Iterator<Item = (&'static Asset, PathBuf)> {
        METADATA
            .iter()
            .chain([&WEIGHTS])
            .map(|asset| (asset, self.model.join(asset.name)))
            .chain([(&RUNTIME, self.runtime.clone())])
    }

    pub fn stamp(&self) -> AssetStamp {
        self.files()
            .map(|(_, path)| {
                let meta = fs::metadata(path).map_err(|error| error.kind())?;
                if !meta.is_file() {
                    return Err(io::ErrorKind::InvalidData);
                }
                Ok((meta.len(), meta.modified().map_err(|error| error.kind())?))
            })
            .collect()
    }

    /// Check the installed files without downloading anything or loading native code.
    pub fn verify(&self) -> Result<(), String> {
        for (asset, path) in self.files() {
            asset.verify(&path)?;
        }
        Ok(())
    }

    /// Provision the persistent model during installation. The verified release
    /// contains the derived int8 weights and the native runtime.
    pub fn install(&self, bundled_weights: &Path) -> Result<(), String> {
        RUNTIME.verify(&self.runtime)?;
        fs::create_dir_all(&self.model)
            .map_err(|error| format!("Cannot create {}: {error}", self.model.display()))?;
        WEIGHTS.install(&self.model, |file| {
            let source = File::open(bundled_weights)?;
            io::copy(&mut source.take(WEIGHTS.size + 1), file)?;
            Ok(())
        })?;
        for asset in &METADATA {
            asset.install(&self.model, |file| asset.download(file))?;
        }
        Ok(())
    }

    /// Repair missing or corrupt metadata files and, when the release bundle's weights
    /// sit beside the binary, restore missing or corrupt weights too.
    pub fn repair(&self) -> Result<(), String> {
        let bundled = env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name(WEIGHTS.name));
        self.repair_with(bundled.as_deref(), |asset, file| asset.download(file))
    }

    fn repair_with(
        &self,
        bundled_weights: Option<&Path>,
        mut fetch: impl FnMut(&Asset, &File) -> io::Result<()>,
    ) -> Result<(), String> {
        RUNTIME.verify(&self.runtime)?;
        let weights_dest = self.model.join(WEIGHTS.name);
        if WEIGHTS.verify(&weights_dest).is_err() {
            let Some(bundled) = bundled_weights.filter(|path| WEIGHTS.verify(path).is_ok()) else {
                return Err(format!(
                    "Missing or corrupt {}. Reinstall gram or run gram install-correction-assets <model>.",
                    WEIGHTS.name
                ));
            };
            fs::create_dir_all(&self.model)
                .map_err(|error| format!("Cannot create {}: {error}", self.model.display()))?;
            WEIGHTS.install(&self.model, |file| {
                let source = File::open(bundled)?;
                io::copy(&mut source.take(WEIGHTS.size + 1), file)?;
                Ok(())
            })?;
        }
        fs::create_dir_all(&self.model)
            .map_err(|error| format!("Cannot create {}: {error}", self.model.display()))?;
        for asset in &METADATA {
            asset.install(&self.model, |file| fetch(asset, file))?;
        }
        self.verify()
    }

    pub fn load(&self) -> Result<CorrectionPipeline, String> {
        self.verify().map_err(|error| {
            format!("Correction assets are unavailable. Reinstall gram. {error}")
        })?;
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get().min(6));
        let proofbird = Proofbird::load(&self.model, &self.runtime, threads).map_err(|error| {
            format!(
                "Cannot load Proofbird with ONNX Runtime. Check that this build supports this system ({error:?})."
            )
        })?;
        Ok(CorrectionPipeline::new(proofbird, SpellingCorrector::new()))
    }
}

struct Asset {
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

impl Asset {
    fn verify(&self, path: &Path) -> Result<(), String> {
        let read_error = |error| format!("Cannot read {}: {error}", path.display());
        let metadata = fs::metadata(path).map_err(read_error)?;
        if !metadata.is_file() || metadata.len() != self.size {
            return Err(format!(
                "{} must be a regular file of {} bytes",
                path.display(),
                self.size
            ));
        }
        let mut digest = Sha256::new();
        let file = File::open(path).map_err(read_error)?;
        io::copy(&mut file.take(self.size + 1), &mut digest).map_err(read_error)?;
        if format!("{:x}", digest.finalize()) != self.sha256 {
            return Err(format!("SHA-256 mismatch for {}", path.display()));
        }
        Ok(())
    }

    fn install(
        &self,
        directory: &Path,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> Result<(), String> {
        let destination = directory.join(self.name);
        if self.verify(&destination).is_ok() {
            return Ok(());
        }
        let install_error = |error| format!("Cannot install {}: {error}", destination.display());
        let mut stage = NamedTempFile::new_in(directory).map_err(install_error)?;
        write(stage.as_file_mut()).map_err(install_error)?;
        self.verify(stage.path())
            .map_err(|error| format!("Cannot verify {}: {error}", self.name))?;
        stage
            .persist(&destination)
            .map_err(|error| install_error(error.error))?;
        Ok(())
    }

    fn download(&self, file: &File) -> io::Result<()> {
        let url = format!(
            "https://huggingface.co/proofbird/gector-bert-en/resolve/{REVISION}/{}?download=true",
            self.name
        );
        let status = Command::new("curl")
            .args([
                "--disable",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-redirs",
                "5",
                "--connect-timeout",
                "10",
                "--max-time",
                "60",
                "--max-filesize",
                &self.size.to_string(),
                "--url",
                &url,
            ])
            .stdout(Stdio::from(file.try_clone()?))
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!("curl exited with {status}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_stamp_changes_with_file_size_or_modification_time() {
        let dir = tempfile::tempdir().unwrap();
        let assets = CorrectionAssets {
            model: dir.path().to_owned(),
            runtime: dir.path().join(RUNTIME.name),
        };
        for (_, path) in assets.files() {
            fs::write(path, b"fixture").unwrap();
        }
        let original = assets.stamp();
        assert_eq!(assets.stamp(), original);

        let runtime = File::options().write(true).open(&assets.runtime).unwrap();
        let old_time = runtime.metadata().unwrap().modified().unwrap();
        let new_time = old_time - std::time::Duration::from_secs(60);
        runtime.set_modified(new_time).unwrap();
        let touched = assets.stamp();
        assert_ne!(touched, original);

        runtime.set_len(1).unwrap();
        runtime.set_modified(new_time).unwrap();
        let resized = assets.stamp();
        assert_ne!(resized, touched);
        fs::remove_file(&assets.runtime).unwrap();
        assert_ne!(assets.stamp(), resized);
    }

    #[test]
    fn repair_fails_when_runtime_or_weights_cannot_be_verified() {
        let dir = tempfile::tempdir().unwrap();
        let assets = CorrectionAssets {
            model: dir.path().join("model"),
            runtime: dir.path().join("missing-runtime.so"),
        };
        let err = assets
            .repair_with(None, |_, _| Ok(()))
            .expect_err("missing runtime must fail repair");
        assert!(err.contains("missing-runtime.so"), "{err}");

        let runtime = dir.path().join("runtime.so");
        fs::write(&runtime, b"bad").unwrap();
        let assets = CorrectionAssets {
            model: dir.path().join("model"),
            runtime,
        };
        let err = assets
            .repair_with(None, |_, _| Ok(()))
            .expect_err("corrupt runtime must fail repair");
        assert!(err.contains("must be a regular file"), "{err}");
    }
}
