//! Exercise the tester policy with disposable profiles and no desktop or external services.
#![cfg(feature = "local-only")]

use std::{fs, process::Command};

use futures::StreamExt;
use gram::{
    SystemClock,
    config::{self, ConfigWatcher, RewriteFields, SharedConfig},
    provider::{ConfiguredRewriter, local::LocalProvider},
    rewrite_page::{self, KeyCache},
};
use gram_core::{
    CorrectionEngine, PlatformAdapter, RewriteError, Rewriter, Tone, Trigger,
    platform::SecretStore, testing::FakePlatformAdapter,
};
use gram_shell::{RewriteChoice, SettingsChange, SettingsInfo};

#[tokio::test]
async fn startup_reload_and_settings_saves_keep_the_saved_connection_dormant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());
    let shared = SharedConfig::default();
    let mut info = SettingsInfo::default();
    let platform = FakePlatformAdapter::default();
    platform.set_keyring_available(true);
    let cache = KeyCache::default();
    let local = LocalProvider::installed_under(dir.path().join("data"), None, SystemClock);
    let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), Some(local));
    for store in [SecretStore::Keyring, SecretStore::File] {
        platform
            .store_secret(store, "openai", "original")
            .await
            .unwrap();
    }

    assert!(watcher.poll_snapshot().is_some());
    assert_eq!(
        watcher.current().core.correction_engine,
        CorrectionEngine::LocalLlm
    );
    assert_eq!(watcher.current().rewrite, RewriteFields::default());

    for (i, provider) in [
        "openai",
        "ollama",
        "llama_cpp",
        "google",
        "openrouter",
        "anthropic",
        "opencode",
        "retired-provider",
        "local",
    ]
    .into_iter()
    .enumerate()
    {
        let saved = format!(
            "blocklist = ['private-app']\n[corrections]\nengine = 'provider'\n\
             [rewrite]\nprovider = '{provider}' # keep\nendpoint = 'https://unused.invalid'\n\
             model = 'custom'\nidle_minutes = {i}\n"
        );
        fs::write(&path, &saved).unwrap();
        let startup = config::load_snapshot(&path).unwrap();
        assert!(watcher.poll_snapshot().is_some());
        assert_eq!(watcher.current(), &startup);
        rewrite_page::put_in_force(&mut info, &shared, startup);
        assert!(shared.get().core.blocks("private-app"));
        assert_eq!(info.config.correction_engine, CorrectionEngine::LocalLlm);
        assert_eq!(info.always_on_sends_to(), None);
        assert_eq!(
            shared.get().rewrite,
            RewriteFields {
                idle_minutes: i as u64,
                ..RewriteFields::default()
            }
        );
        assert_eq!(info.rewrite.provider, RewriteChoice::Local);
        assert_eq!(
            rewriter.download_offer(Trigger::Rewrite).unwrap().name,
            "Qwen3.5-0.8B"
        );
        rewrite_page::update_download(&mut info.rewrite, &rewriter);
        assert_eq!(
            info.rewrite.offer,
            rewriter.download_offer(Trigger::Rewrite)
        );
        assert_eq!(info.rewrite.download, gram_shell::LocalDownloadState::Idle);
        rewriter.warm_up().await;
        assert_eq!(
            rewriter.rewrite("sample".into(), Tone::Formal).next().await,
            Some(Err(RewriteError::Unavailable))
        );
        assert!(!dir.path().join("data").exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);

        for change in [
            SettingsChange::RewriteProvider(RewriteChoice::Local),
            SettingsChange::RewriteEndpoint("another".into()),
            SettingsChange::RewriteModel("another".into()),
            SettingsChange::CorrectionEngine(CorrectionEngine::Provider),
            SettingsChange::StoreApiKey(RewriteChoice::OpenAi, "replacement".into()),
            SettingsChange::StoreApiKeyInFile(RewriteChoice::OpenAi, "replacement".into()),
        ] {
            assert!(
                rewrite_page::apply(change, &path, platform.clone(), &rewriter, &cache)
                    .await
                    .is_err()
            );
        }
        rewrite_page::apply(
            SettingsChange::Sounds(false),
            &path,
            platform.clone(),
            &rewriter,
            &cache,
        )
        .await
        .unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains(&saved));
        assert!(!config::load(&path).unwrap().sounds);
    }
    config::save(&path, SettingsChange::IdleMinutes(42)).unwrap();
    assert_eq!(
        config::load_snapshot(&path).unwrap().rewrite.idle_minutes,
        42
    );
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("model = 'custom'")
    );
    for store in [SecretStore::Keyring, SecretStore::File] {
        assert_eq!(
            platform
                .read_secret(store, "openai")
                .await
                .unwrap()
                .as_deref(),
            Some("original")
        );
    }
}

#[test]
fn tester_honors_the_local_tier_and_preserves_a_dormant_provider() {
    use gram_core::LocalModelTier;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let dormant = "[rewrite]\nprovider = 'openai'\nmodel = ['legacy']\nendpoint = 'unused'\n";
    fs::write(&path, dormant).unwrap();
    let local = LocalProvider::installed_under(dir.path().join("data"), None, SystemClock);
    let rewriter = ConfiguredRewriter::new(Some(path.clone()), Some(local));
    for tier in LocalModelTier::ALL {
        config::save(&path, SettingsChange::LocalModel(tier)).unwrap();
        let fields = config::load_snapshot(&path).unwrap().rewrite;
        assert_eq!(fields.provider, RewriteChoice::Local);
        assert!(fields.model.is_empty() && fields.endpoint.is_empty());
        assert_eq!(fields.local_model, tier);
        assert_eq!(
            rewriter.download_offer(Trigger::Rewrite).unwrap().name,
            tier.model_name()
        );
        assert!(fs::read_to_string(&path).unwrap().contains(dormant));
        assert!(!dir.path().join("data").exists());
    }
}

#[test]
fn cli_ignores_environment_overrides_and_keeps_saved_settings() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".config/gram");
    fs::create_dir_all(&dir).unwrap();
    let saved = "[rewrite]\nprovider = 'legacy'\nmodel = ['old']\nendpoint = 'unused'\n";
    fs::write(dir.join("config.toml"), saved).unwrap();
    fs::write(dir.join("secrets"), "unchanged").unwrap();
    let run = |arg| {
        Command::new(env!("CARGO_BIN_EXE_gram"))
            .env_clear()
            .env("HOME", home.path())
            .env("XDG_RUNTIME_DIR", home.path())
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env("GRAM_OPENAI_API_KEY", "unused")
            .env("GRAM_LOCAL_ONLY", "0")
            .arg(arg)
            .output()
            .unwrap()
    };
    assert_eq!(run("build-info").stdout, b"local-only\n");
    assert!(run("mute").status.success());
    assert!(
        fs::read_to_string(dir.join("config.toml"))
            .unwrap()
            .contains(saved)
    );
    assert_eq!(
        fs::read_to_string(dir.join("secrets")).unwrap(),
        "unchanged"
    );
}

/// Use a disposable copy of the pinned assets. This never downloads a model.
#[tokio::test]
#[ignore = "requires GRAM_LOCAL_DATA with the pinned model and runtime"]
async fn saved_remote_settings_still_run_the_real_local_model() {
    let data = std::env::var_os("GRAM_LOCAL_DATA").expect("use disposable pinned assets");
    let local = LocalProvider::installed_under(data.into(), None, SystemClock);
    assert!(local.assets().verify_model());
    assert!(local.assets().verify_runtime());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let saved = "[rewrite]\nprovider='openai'\nendpoint='https://unused.invalid'\n";
    fs::write(&file, saved).unwrap();
    let rewriter = ConfiguredRewriter::new(Some(file.clone()), Some(local));
    let mut stream = rewriter.rewrite(
        "I wanted to let you know the meeting is at noon.".into(),
        Tone::Concise,
    );
    let mut answer = String::new();
    while let Some(chunk) = stream.next().await {
        answer.push_str(&chunk.unwrap());
    }
    assert!(!answer.trim().is_empty());
    assert_eq!(fs::read_to_string(file).unwrap(), saved);
    rewriter.stop_local();
}
