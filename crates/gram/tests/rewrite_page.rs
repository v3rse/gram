//! The Rewrite page's view of a key. The fake adapter stands in for the keyring.

#![cfg(not(feature = "local-only"))]

mod common;

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use gram::config::{SharedConfig, ValidatedConfig, parse_snapshot};
use gram::host::tray::{MenuEntry, TrayState};
use gram::provider::ConfiguredRewriter;
use gram::rewrite_page;
use gram_core::platform::{PlatformError, SecretStore};
use gram_core::testing::FakePlatformAdapter;
use gram_core::{FILE_WARNING, KEYRING_STORED, NO_PASSWORD_NOTE};
use gram_core::{PlatformAdapter, RewriteError, Rewriter, Tone};
use gram_shell::{RewriteChoice, SettingsChange, SettingsInfo};
use tokio::io::AsyncWriteExt;

const KEY: &str = "sk-page-test-key";

#[tokio::test]
async fn unavailable_keyring_is_reported_when_no_fallback_key_exists() {
    let adapter = FakePlatformAdapter::default();
    let lookup = rewrite_page::KeyCache::default().lookup(adapter.clone(), |_| None);
    assert_eq!(
        lookup("GRAM_OPENAI_API_KEY"),
        Err(gram_core::platform::PlatformError::KeyringUnavailable)
    );
    adapter
        .store_secret(SecretStore::File, "openai", KEY)
        .await
        .unwrap();
    assert_eq!(lookup("GRAM_OPENAI_API_KEY").unwrap().as_deref(), Some(KEY));
}

#[tokio::test]
async fn rewrite_distinguishes_a_locked_keyring_from_a_missing_key() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_keyring_available(true);
    adapter.set_keyring_locked(true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[rewrite]\nprovider = \"openai\"\nmodel = \"test\"\n",
    )
    .unwrap();
    let rewriter = ConfiguredRewriter::new(Some(path), None)
        .with_key_lookup(rewrite_page::KeyCache::default().lookup(adapter.clone(), |_| None));
    let error = rewriter
        .rewrite("private text".into(), Tone::Concise)
        .next()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(
        error,
        gram_core::RewriteError::KeyStore(gram_core::platform::PlatformError::KeyringLocked)
    );

    adapter.set_keyring_locked(false);
    let error = rewriter
        .rewrite("private text".into(), Tone::Concise)
        .next()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error, gram_core::RewriteError::Auth);

    adapter.set_keyring_available(false);
    let error = rewriter
        .rewrite("private text".into(), Tone::Concise)
        .next()
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(
        error,
        gram_core::RewriteError::KeyStore(gram_core::platform::PlatformError::KeyringUnavailable)
    );
}

#[tokio::test]
async fn key_optional_rewrite_providers_run_without_an_accessible_keyring() {
    for provider in ["ollama", "llama_cpp"] {
        for error in [
            PlatformError::KeyringLocked,
            PlatformError::KeyringUnavailable,
            PlatformError::Unavailable,
        ] {
            let adapter = FakePlatformAdapter::default();
            let locked = error == PlatformError::KeyringLocked;
            adapter.set_keyring_available(locked);
            adapter.set_keyring_locked(locked);
            let (listener, endpoint) = common::stub().await;
            let lookup = rewrite_page::KeyCache::default().lookup(adapter, |_| None);
            let rewriter = optional_rewriter(provider, &endpoint).with_key_lookup(move |name| {
                if error == PlatformError::Unavailable {
                    // A generic Secret Service failure at the storage lookup boundary.
                    Err(error)
                } else {
                    lookup(name)
                }
            });
            let server = tokio::spawn(async move {
                let (mut conn, headers, _) = common::request(listener).await;
                assert!(!headers.to_ascii_lowercase().contains("authorization:"));
                conn.write_all(common::EVENT_HEADERS.as_bytes())
                    .await
                    .unwrap();
                conn.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n").await.unwrap();
            });
            let result = rewriter
                .rewrite("private text".into(), Tone::Concise)
                .next()
                .await;
            assert_eq!(result, Some(Ok("Done".into())), "{provider}, {error:?}");
            server.await.unwrap();
        }
    }
}

fn optional_rewriter(provider: &str, endpoint: &str) -> ConfiguredRewriter {
    let snapshot = parse_snapshot(&format!(
        "[rewrite]\nprovider = \"{provider}\"\nmodel = \"test\"\nendpoint = \"{endpoint}/v1\"\n"
    ))
    .unwrap();
    ConfiguredRewriter::from_snapshot(SharedConfig::new(snapshot), None)
}

#[tokio::test]
async fn key_optional_rewrite_uses_the_unlock_hint_only_after_auth_fails_with_locked_storage() {
    for (lookup, status, expected) in [
        (
            Err(PlatformError::KeyringLocked),
            "401 Unauthorized",
            RewriteError::KeyStore(PlatformError::KeyringLocked),
        ),
        (
            Err(PlatformError::KeyringLocked),
            "429 Too Many Requests",
            RewriteError::RateLimited,
        ),
        (
            Err(PlatformError::KeyringLocked),
            "503 Service Unavailable",
            RewriteError::Unavailable,
        ),
        (
            Err(PlatformError::KeyringUnavailable),
            "401 Unauthorized",
            RewriteError::Auth,
        ),
        (
            Err(PlatformError::Unavailable),
            "403 Forbidden",
            RewriteError::Auth,
        ),
        (Ok(None), "401 Unauthorized", RewriteError::Auth),
        (Ok(Some(KEY)), "401 Unauthorized", RewriteError::Auth),
    ] {
        let (listener, endpoint) = common::stub().await;
        let server = tokio::spawn(async move {
            let (mut conn, headers, _) = common::request(listener).await;
            assert_eq!(
                common::lower(&headers).contains("authorization: bearer "),
                matches!(lookup, Ok(Some(_)))
            );
            let body = "{\"error\":\"response detail must stay private\"}";
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            conn.write_all(response.as_bytes()).await.unwrap();
        });
        let rewriter = optional_rewriter("llama_cpp", &endpoint)
            .with_key_lookup(move |_| lookup.map(|key| key.map(str::to_owned)));
        assert_eq!(
            rewriter
                .rewrite("A draft.".into(), Tone::Concise)
                .next()
                .await,
            Some(Err(expected)),
            "locked={}, {status}",
            lookup == Err(PlatformError::KeyringLocked)
        );
        server.await.unwrap();
    }
}

fn fields(provider: RewriteChoice) -> gram::config::RewriteFields {
    gram::config::RewriteFields {
        provider,
        endpoint: String::new(),
        model: String::new(),
        ..Default::default()
    }
}

#[tokio::test]
async fn the_page_names_the_keyring_and_never_shows_the_key() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_keyring_available(true);
    adapter.set_keyring_no_password(Some(true));
    let api = gram_core::ApiKeys::new(adapter.clone());
    api.store(gram_core::KeyedProvider::OpenAi, KEY)
        .await
        .unwrap();
    let shown = rewrite_page::view(&adapter, &fields(RewriteChoice::OpenAi), false, 0, |_| {
        false
    })
    .await;
    assert_eq!(shown.key_line, KEYRING_STORED);
    assert_eq!(shown.key_note, NO_PASSWORD_NOTE);
    assert!(shown.key_present);
    assert!(!shown.key_read_only);
    let text = format!("{shown:?}");
    assert!(!text.contains(KEY));
    assert!(!text.to_lowercase().contains("encrypted"));
}

#[tokio::test]
async fn a_missing_keyring_is_a_warning_on_the_page() {
    let adapter = FakePlatformAdapter::default();
    let shown = rewrite_page::view(
        &adapter,
        &fields(RewriteChoice::Anthropic),
        false,
        0,
        |_| false,
    )
    .await;
    assert_eq!(shown.key_line, FILE_WARNING);
    assert!(!shown.key_read_only);
    assert!(!shown.key_line.to_lowercase().contains("encrypted"));
}

#[tokio::test]
async fn an_environment_variable_makes_the_key_read_only_without_revealing_it() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_keyring_available(true);
    let shown = rewrite_page::view(&adapter, &fields(RewriteChoice::OpenAi), false, 0, |name| {
        name == "GRAM_OPENAI_API_KEY"
    })
    .await;
    assert!(shown.key_read_only);
    assert!(shown.key_present);
    assert!(shown.key_line.is_empty());
    assert!(!format!("{shown:?}").contains(KEY));
}

#[tokio::test]
async fn the_local_provider_has_no_key_line() {
    let adapter = FakePlatformAdapter::default();
    let shown = rewrite_page::view(
        &adapter,
        &fields(RewriteChoice::Local),
        true,
        1_000_000,
        |_| true,
    )
    .await;
    assert!(shown.key_line.is_empty());
    assert!(shown.model_installed);
    assert_eq!(shown.model_bytes, 1_000_000);
}

#[tokio::test]
async fn a_key_is_read_when_a_rewrite_needs_it_and_a_miss_is_tried_again() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_keyring_available(true);
    let cache = rewrite_page::KeyCache::default();
    let lookup = cache.lookup(adapter.clone(), |_| None);
    assert_eq!(lookup("GRAM_OPENAI_API_KEY").unwrap(), None);
    assert_eq!(lookup("NOT_A_KEY").unwrap(), None);

    gram_core::ApiKeys::new(adapter.clone())
        .store(gram_core::KeyedProvider::OpenAi, KEY)
        .await
        .unwrap();
    assert_eq!(lookup("GRAM_OPENAI_API_KEY").unwrap().as_deref(), Some(KEY));
    // A found key stays cached, so a later change in the keyring is not read again.
    gram_core::ApiKeys::new(adapter.clone())
        .store(gram_core::KeyedProvider::OpenAi, "sk-replaced")
        .await
        .unwrap();
    assert_eq!(lookup("GRAM_OPENAI_API_KEY").unwrap().as_deref(), Some(KEY));

    let from_env = cache.lookup(adapter, |name| {
        (name == "GRAM_OPENAI_API_KEY").then(|| "env-key".to_owned())
    });
    assert_eq!(
        from_env("GRAM_OPENAI_API_KEY").unwrap().as_deref(),
        Some("env-key")
    );
}

#[tokio::test]
async fn saving_a_key_uses_the_provider_in_the_change() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_keyring_available(true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[rewrite]\nprovider = \"anthropic\"\n").unwrap();
    let cache = rewrite_page::KeyCache::default();
    let rewriter = ConfiguredRewriter::new(None, None);
    rewrite_page::apply(
        SettingsChange::StoreApiKey(RewriteChoice::OpenAi, KEY.into()),
        &path,
        adapter.clone(),
        &rewriter,
        &cache,
    )
    .await
    .unwrap();
    assert_eq!(
        adapter
            .stored_secret(SecretStore::Keyring, "openai")
            .as_deref(),
        Some(KEY)
    );
    assert_eq!(
        adapter.stored_secret(SecretStore::Keyring, "anthropic"),
        None
    );
    assert!(!std::fs::read_to_string(&path).unwrap().contains(KEY));
    assert_eq!(
        cache.lookup(adapter, |_| None)("GRAM_OPENAI_API_KEY")
            .unwrap()
            .as_deref(),
        Some(KEY)
    );
}

#[tokio::test]
async fn a_locked_keyring_refuses_silent_file_fallback_and_shows_locked_status() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_keyring_available(true);
    adapter.set_keyring_locked(true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let cache = rewrite_page::KeyCache::default();
    let rewriter = ConfiguredRewriter::new(None, None);

    let err = rewrite_page::apply(
        SettingsChange::StoreApiKey(RewriteChoice::OpenAi, KEY.into()),
        &path,
        adapter.clone(),
        &rewriter,
        &cache,
    )
    .await
    .unwrap_err();
    assert!(err.contains("locked"), "{err}");
    assert_eq!(adapter.stored_secret(SecretStore::File, "openai"), None);

    let shown = rewrite_page::view(&adapter, &fields(RewriteChoice::OpenAi), false, 0, |_| {
        false
    })
    .await;
    assert!(shown.keyring_available);
    assert!(shown.key_line.contains("locked"), "{}", shown.key_line);
}

#[tokio::test]
async fn a_missing_keyring_requires_consent_in_apply_before_file_write() {
    let adapter = FakePlatformAdapter::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let cache = rewrite_page::KeyCache::default();
    let rewriter = ConfiguredRewriter::new(None, None);

    let err = rewrite_page::apply(
        SettingsChange::StoreApiKey(RewriteChoice::OpenAi, KEY.into()),
        &path,
        adapter.clone(),
        &rewriter,
        &cache,
    )
    .await
    .unwrap_err();
    assert!(err.contains("Confirm"), "{err}");
    assert_eq!(adapter.stored_secret(SecretStore::File, "openai"), None);

    rewrite_page::apply(
        SettingsChange::StoreApiKeyInFile(RewriteChoice::OpenAi, KEY.into()),
        &path,
        adapter.clone(),
        &rewriter,
        &cache,
    )
    .await
    .unwrap();
    assert_eq!(
        adapter
            .stored_secret(SecretStore::File, "openai")
            .as_deref(),
        Some(KEY)
    );
}

/// The daemon's two copies: the page the menu is drawn from, and the config Corrections read.
struct Daemon {
    view: Arc<Mutex<SettingsInfo>>,
    shared: SharedConfig,
    adapter: FakePlatformAdapter,
    rewriter: ConfiguredRewriter,
}

impl Daemon {
    fn start(config: &str) -> Self {
        let shared = SharedConfig::default();
        let daemon = Self {
            view: Arc::default(),
            rewriter: ConfiguredRewriter::from_snapshot(shared.clone(), None),
            shared,
            adapter: FakePlatformAdapter::default(),
        };
        daemon.adapter.set_keyring_available(true);
        daemon.change(config);
        daemon
    }

    /// A config edit, as the daemon's watcher applies one.
    fn change(&self, config: &str) {
        let next = snapshot(config);
        let mut view = self.view.lock().unwrap();
        view.config = next.core.clone();
        rewrite_page::put_in_force(&mut view, &self.shared, next);
    }

    async fn refresh(&self) {
        rewrite_page::refresh(
            &self.view,
            &self.adapter,
            &self.rewriter,
            &self.shared,
            |_| false,
        )
        .await;
    }

    /// The Always-on menu item on both desktops.
    fn menu(&self) -> String {
        let state = TrayState::from(&*self.view.lock().unwrap());
        state
            .menu()
            .into_iter()
            .find_map(|entry| match entry {
                MenuEntry::Check { label, .. } => Some(label),
                _ => None,
            })
            .unwrap()
    }
}

fn snapshot(config: &str) -> ValidatedConfig {
    parse_snapshot(config).unwrap()
}

const ON_ANTHROPIC: &str =
    "[corrections]\nengine = \"provider\"\n[rewrite]\nprovider = \"anthropic\"\n";
const ON_OPENAI: &str = "[corrections]\nengine = \"provider\"\n[rewrite]\nprovider = \"openai\"\n";
const ON_LOCAL: &str = "[corrections]\nengine = \"provider\"\n[rewrite]\nprovider = \"local\"\n";
const NAMES_ANTHROPIC: &str = "Quiet hints (sends text to Anthropic)";
const NAMES_OPENAI: &str = "Quiet hints (sends text to OpenAI)";

#[tokio::test]
async fn the_menu_names_the_provider_after_a_restart() {
    let daemon = Daemon::start(ON_ANTHROPIC);
    daemon.refresh().await;
    assert_eq!(daemon.menu(), NAMES_ANTHROPIC);
}

#[tokio::test]
async fn a_failed_key_read_at_restart_does_not_hide_the_destination() {
    let daemon = Daemon::start("");
    daemon
        .adapter
        .set_secret_read_error(Some(PlatformError::Unavailable));
    daemon.change(ON_ANTHROPIC);
    daemon.refresh().await;
    assert_eq!(daemon.menu(), NAMES_ANTHROPIC);
}

#[tokio::test]
async fn a_failed_key_read_after_a_provider_change_does_not_keep_the_old_name() {
    let daemon = Daemon::start(ON_ANTHROPIC);
    daemon.refresh().await;
    daemon
        .adapter
        .set_secret_read_error(Some(PlatformError::Unavailable));
    daemon.change(ON_OPENAI);
    daemon.refresh().await;
    assert_eq!(daemon.menu(), NAMES_OPENAI);
    assert_eq!(
        daemon.view.lock().unwrap().rewrite.key_line,
        PlatformError::Unavailable.to_string()
    );

    // A retry that reads the store keeps the same name.
    daemon.adapter.set_secret_read_error(None);
    daemon.refresh().await;
    assert_eq!(daemon.menu(), NAMES_OPENAI);
}

#[tokio::test]
async fn a_failed_key_save_keeps_the_name_of_the_provider_still_in_force() {
    let daemon = Daemon::start(ON_ANTHROPIC);
    daemon.refresh().await;
    daemon.adapter.set_keyring_locked(true);
    let dir = tempfile::tempdir().unwrap();
    rewrite_page::apply(
        SettingsChange::StoreApiKey(RewriteChoice::OpenAi, KEY.into()),
        &dir.path().join("config.toml"),
        daemon.adapter.clone(),
        &daemon.rewriter,
        &rewrite_page::KeyCache::default(),
    )
    .await
    .unwrap_err();
    daemon.refresh().await;
    assert_eq!(daemon.menu(), NAMES_ANTHROPIC);
}

#[tokio::test]
async fn the_menu_changes_before_the_key_store_answers() {
    let daemon = Daemon::start(ON_LOCAL);
    daemon.refresh().await;
    assert_eq!(daemon.menu(), "Quiet hints");
    // An unlock prompt can hold the read for minutes. No refresh has finished here.
    daemon.change(ON_ANTHROPIC);
    assert_eq!(daemon.menu(), NAMES_ANTHROPIC);
}

#[tokio::test]
async fn a_slow_key_read_does_not_bring_back_the_old_name() {
    let daemon = Daemon::start(ON_ANTHROPIC);
    let (view, shared) = (daemon.view.clone(), daemon.shared.clone());
    // The Provider changes while gram waits for the Anthropic key.
    daemon.adapter.on_secret_read(move || {
        rewrite_page::put_in_force(&mut view.lock().unwrap(), &shared, snapshot(ON_OPENAI));
    });
    daemon.refresh().await;
    assert_eq!(daemon.menu(), NAMES_OPENAI);
    // Nothing read for Anthropic is shown beside OpenAI.
    assert_eq!(daemon.view.lock().unwrap().rewrite.key_line, "");
}
