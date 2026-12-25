//! Offline smoke tests for the real engines in the macOS dev bundle.

#![cfg(target_os = "macos")]

use std::{
    io::ErrorKind,
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process,
    time::{Duration, Instant},
};

use futures::{StreamExt, TryStreamExt, channel::mpsc};
use gram::{
    SystemClock,
    correction_assets::CorrectionAssets,
    provider::local::{LocalAssets, LocalProvider, ProcessLauncher},
};
use gram_core::{
    Command, Core, SurfaceState, Tone, Trigger,
    testing::{FakeField, FakePlatformAdapter},
};

fn bundled_gram() -> PathBuf {
    let failure = TcpListener::bind("127.0.0.1:0").expect_err("run under the offline sandbox");
    assert_eq!(failure.kind(), ErrorKind::PermissionDenied);
    let failure = TcpStream::connect("127.0.0.1:1").expect_err("the sandbox must deny IP connects");
    assert_eq!(failure.kind(), ErrorKind::PermissionDenied);
    PathBuf::from(std::env::var_os("GRAM_MACOS_APP").expect("set GRAM_MACOS_APP"))
        .join("Contents/MacOS/gram")
}

#[tokio::test]
#[ignore = "requires prepared macOS assets and the offline sandbox"]
async fn fix_from_dev_bundle() {
    let binary = bundled_gram();
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    // Ask the packaged executable to resolve its own assets offline. Other
    // doctor checks (such as Accessibility) can fail in the isolated home.
    let doctor = process::Command::new(&binary)
        .arg("doctor")
        .env("HOME", scratch.path())
        .output()
        .expect("run bundled gram doctor");
    let report = String::from_utf8(doctor.stdout).unwrap();
    assert!(report.contains("Correction assets: ✓\n"), "{report}");

    let assets = CorrectionAssets::for_target("aarch64-apple-darwin", scratch.path(), &binary)
        .expect("macOS Correction assets are pinned");
    let pipeline = assets.load().expect("load verified bundle assets");
    let adapter = FakePlatformAdapter::new(FakeField::new("We was waiting."));
    let mut core = Core::new(adapter.clone(), pipeline, SystemClock);
    let (commands, inbox) = mpsc::unbounded();
    let (surfaces, mut states) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            () = core.run(inbox, |state| { let _ = surfaces.unbounded_send(state); }) => {
                panic!("Core stopped before applying the Fix");
            }
            () = async {
                while let Some(state) = states.next().await {
                    if let SurfaceState::Applied { .. } = state {
                        assert_eq!(adapter.field_text().as_deref(), Some("We were waiting."));
                        return;
                    }
                    if matches!(state, SurfaceState::Notice { .. } | SurfaceState::Error { .. }) {
                        panic!("Fix failed: {state:?}");
                    }
                }
                panic!("No applied Fix");
            } => {}
        }
    })
    .await
    .expect("Fix completed");
}

#[tokio::test]
#[ignore = "requires prepared macOS assets and the offline sandbox"]
async fn rewrite_with_bundled_supervisor() {
    let binary = bundled_gram();
    let data = PathBuf::from(std::env::var_os("GRAM_LOCAL_DATA").expect("set GRAM_LOCAL_DATA"));
    let assets = LocalAssets::try_pinned(&data).expect("macOS Rewrite assets are pinned");
    assert!(
        assets.installed(),
        "stage the pinned model and server first"
    );
    let socket_parent = tempfile::tempdir_in("/tmp").expect("short path for the Unix socket");
    let launcher = ProcessLauncher::new(
        assets.server_binary(),
        assets.model_path().into(),
        Some(socket_parent.path().to_owned()),
        6,
    )
    .with_supervisor(binary);
    let provider = LocalProvider::new(assets, launcher, SystemClock);
    let started = Instant::now();
    provider
        .warm_up(None)
        .await
        .expect("start the verified local runtime");
    eprintln!("llama-server ready in {:?}", started.elapsed());
    let input = "We are currently in the process of testing the new editor.";
    let chunks: Vec<_> = provider
        .rewrite(None, input.into(), Tone::Concise)
        .try_collect()
        .await
        .expect("local Rewrite over a Unix socket");
    let output = chunks.concat();
    let words: Vec<_> = output
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    assert!(
        words.len() < input.split_whitespace().count()
            && words
                .iter()
                .any(|word| matches!(word.as_str(), "test" | "testing" | "tests"))
            && words.windows(2).any(|pair| pair == ["new", "editor"]),
        "expected a shorter rewrite about testing the new editor, got {output:?}"
    );
}
