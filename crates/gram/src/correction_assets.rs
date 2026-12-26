use std::{
    env,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, OnceLock},
    time::SystemTime,
};

use gram_core::{
    Clock, Correction, CorrectionPipeline, CorrectionStream, Corrector, Dictionary, SurfaceError,
    TextFix, engines::proofbird::Proofbird, fix_text,
};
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

struct TargetRuntimePin {
    target: &'static str,
    runtime: Asset,
}

const TARGET_RUNTIMES: &[TargetRuntimePin] = &[
    TargetRuntimePin {
        target: "x86_64-unknown-linux-gnu",
        runtime: Asset {
            name: "libonnxruntime.so.1.32.0",
            size: 34_824_680,
            sha256: "6c1585d1bbf45b0712ea4a21b705c5fcb4ba04ff2e30f1fbf81a49faf658638f",
        },
    },
    TargetRuntimePin {
        target: "aarch64-apple-darwin",
        // Includes the ad-hoc signature in Microsoft's wheel.
        runtime: Asset {
            name: "libonnxruntime.1.32.0.dylib",
            size: 35_272_344,
            sha256: "fa585fabbea65b823b9a8f7e27d46aee3989d1be7e36b528203d3a1fd613aae7",
        },
    },
];

/// Returns the pinned ONNX Runtime library for `target`, failing closed when unpinned.
pub fn runtime_for_target(target: &str) -> Result<Asset, String> {
    match TARGET_RUNTIMES.iter().find(|entry| entry.target == target) {
        Some(entry) => Ok(entry.runtime),
        None => Err(format!(
            "No Correction ONNX Runtime pin is configured for target {target}"
        )),
    }
}

/// The size and change time of each asset file, so a check can tell whether the files changed
/// since it last hashed them.
pub type AssetStamp = Vec<Result<(u64, SystemTime), io::ErrorKind>>;

/// Locations of the persistent Correction model and this build's native runtime.
pub struct CorrectionAssets {
    model: PathBuf,
    runtime: PathBuf,
    runtime_pin: Asset,
    bundled: bool,
}

impl CorrectionAssets {
    pub fn for_installation() -> Result<Self, String> {
        // Check target pin before touching environment paths so unpinned targets fail closed.
        let _ = runtime_for_target(crate::release_key::BUILD_TARGET)?;
        let data = crate::host::paths::data_home()
            .ok_or("Cannot locate Correction assets: set HOME or XDG_DATA_HOME")?;
        let binary = env::current_exe()
            .map_err(|error| format!("Cannot locate the gram executable: {error}"))?;
        // On Linux current_exe resolves the install symlink to the running version.
        Self::for_target(crate::release_key::BUILD_TARGET, &data, &binary)
    }

    /// Resolve Correction asset paths for a specific target triple.
    pub fn for_target(target: &str, data: &Path, binary: &Path) -> Result<Self, String> {
        let runtime_pin = runtime_for_target(target)?;
        if target == "aarch64-apple-darwin"
            && binary.ends_with("Contents/MacOS/gram")
            && let Some(contents) = binary.parent().and_then(Path::parent)
        {
            return Ok(Self {
                model: contents.join("Resources/proofbird"),
                runtime: contents.join("Frameworks").join(runtime_pin.name),
                runtime_pin,
                bundled: true,
            });
        }
        Ok(Self {
            model: data.join("gram/corrections/proofbird").join(REVISION),
            runtime: binary.with_file_name("lib").join(runtime_pin.name),
            runtime_pin,
            bundled: false,
        })
    }

    fn files(&self) -> impl Iterator<Item = (&Asset, PathBuf)> {
        METADATA
            .iter()
            .chain([&WEIGHTS])
            .map(|asset| (asset, self.model.join(asset.name)))
            .chain([(&self.runtime_pin, self.runtime.clone())])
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
        if self.bundled {
            return self.verify();
        }
        self.runtime_pin.verify(&self.runtime)?;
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
        if self.bundled {
            return self.verify();
        }
        self.runtime_pin.verify(&self.runtime)?;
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
        Ok(CorrectionPipeline::new(proofbird, SpellingCorrector::new())
            .with_lexical_capitals(gram_spelling::has_lexical_capital))
    }
}

struct SharedSpelling(Arc<SpellingCorrector>);

impl Corrector for SharedSpelling {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        self.0.correct(text)
    }
}

/// Run the real Correction pipeline and Undo builder on an in-window practice field.
///
/// When Proofbird grammar assets are missing on a clean offline profile, this runs the
/// built-in spelling engine alone through [`CorrectionPipeline::spelling_only`] while
/// keeping [`CorrectionPipeline::is_available`] false so Setup still flags missing assets.
pub async fn fix_practice_text(
    loaded: &CorrectionPipeline,
    dictionary: &Dictionary,
    clock: &impl Clock,
    passage: &str,
) -> Result<Option<TextFix>, SurfaceError> {
    if loaded.is_available() {
        return fix_text(loaded, clock, passage).await;
    }
    let fallback = CorrectionPipeline::spelling_only(SharedSpelling(shared_spelling()))
        .share_dictionary(dictionary.clone());
    fix_text(&fallback, clock, passage).await
}

fn shared_spelling() -> Arc<SpellingCorrector> {
    static SPELLING: OnceLock<Arc<SpellingCorrector>> = OnceLock::new();
    Arc::clone(SPELLING.get_or_init(|| Arc::new(SpellingCorrector::new())))
}

/// Check `passage` with the built-in spelling engine alone for Practice and
/// read-only spelling suggestions. It runs on this computer whatever engine is configured, and
/// the pipeline keeps the Dictionary and Protected text out of its corrections.
pub async fn spell_practice_text(
    dictionary: &Dictionary,
    clock: &impl Clock,
    passage: &str,
) -> Result<Vec<Correction>, SurfaceError> {
    let spelling = CorrectionPipeline::spelling_only(SharedSpelling(shared_spelling()))
        .with_lexical_capitals(gram_spelling::has_lexical_capital)
        .share_dictionary(dictionary.clone());
    Ok(fix_text(&spelling, clock, passage)
        .await?
        .map(|fix| fix.undo.original_corrections())
        .unwrap_or_default())
}

/// One pinned file expected on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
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

    fn linux_pin() -> Asset {
        runtime_for_target("x86_64-unknown-linux-gnu").unwrap()
    }

    #[test]
    fn runtime_pin_resolves_for_linux_and_macos_and_rejects_unknown_targets() {
        let linux = runtime_for_target("x86_64-unknown-linux-gnu").unwrap();
        assert_eq!(linux.name, "libonnxruntime.so.1.32.0");
        assert_eq!(linux.size, 34_824_680);

        let macos = runtime_for_target("aarch64-apple-darwin").unwrap();
        assert_eq!(macos.name, "libonnxruntime.1.32.0.dylib");
        assert_eq!(macos.size, 35_272_344);

        let unknown = runtime_for_target("riscv64gc-unknown-linux-gnu")
            .expect_err("unknown target must fail closed");
        assert!(unknown.contains("riscv64gc-unknown-linux-gnu"), "{unknown}");
    }

    #[test]
    fn for_target_resolves_bundle_assets_and_rejects_unknown_targets() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let bin = dir.path().join("bin/gram");

        let linux = CorrectionAssets::for_target("x86_64-unknown-linux-gnu", &data, &bin).unwrap();
        assert_eq!(
            linux.runtime,
            dir.path().join("bin/lib/libonnxruntime.so.1.32.0")
        );

        let contents = dir.path().join("gram.app/Contents");
        let macos = CorrectionAssets::for_target(
            "aarch64-apple-darwin",
            &data,
            &contents.join("MacOS/gram"),
        )
        .unwrap();
        assert_eq!(macos.model, contents.join("Resources/proofbird"));
        assert_eq!(
            macos.runtime,
            contents.join("Frameworks/libonnxruntime.1.32.0.dylib")
        );
        let err = macos.repair_with(None, |_, _| panic!("bundle repair must never fetch"));
        assert!(err.unwrap_err().contains("Resources/proofbird/config.json"));
        assert!(!macos.model.exists());
        let err = CorrectionAssets::for_target("riscv64gc-unknown-linux-gnu", &data, &bin)
            .err()
            .expect("unknown target must fail");
        assert!(err.contains("riscv64gc-unknown-linux-gnu"), "{err}");
        assert!(!data.exists());
    }

    #[test]
    fn asset_stamp_changes_with_file_size_or_modification_time() {
        let dir = tempfile::tempdir().unwrap();
        let runtime_pin = linux_pin();
        let assets = CorrectionAssets {
            model: dir.path().to_owned(),
            runtime: dir.path().join(runtime_pin.name),
            runtime_pin,
            bundled: false,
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
        let runtime_pin = linux_pin();
        let assets = CorrectionAssets {
            model: dir.path().join("model"),
            runtime: dir.path().join("missing-runtime.so"),
            runtime_pin,
            bundled: false,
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
            runtime_pin,
            bundled: false,
        };
        let err = assets
            .repair_with(None, |_, _| Ok(()))
            .expect_err("corrupt runtime must fail repair");
        assert!(err.contains("must be a regular file"), "{err}");
    }
}
