//! The Rewrite page's view of a key. The fake adapter stands in for the keyring.

#![cfg(target_os = "linux")]

mod common;

use futures::StreamExt;
use gram::provider::ConfiguredRewriter;
use gram::rewrite_page;
use gram_core::platform::SecretStore;
use gram_core::testing::FakePlatformAdapter;
use gram_core::{FILE_WARNING, KEYRING_STORED, NO_PASSWORD_NOTE};
use gram_core::{PlatformAdapter, Rewriter, Tone};
use gram_shell::{RewriteChoice, SettingsChange};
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
        for locked in [true, false] {
            let adapter = FakePlatformAdapter::default();
            adapter.set_keyring_available(locked);
            adapter.set_keyring_locked(locked);
            let (listener, endpoint) = common::stub().await;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            std::fs::write(
            &path,
            format!("[rewrite]\nprovider = \"{provider}\"\nmodel = \"test\"\nendpoint = \"{endpoint}/v1\"\n"),
        )
        .unwrap();
            let rewriter = ConfiguredRewriter::new(Some(path), None)
                .with_key_lookup(rewrite_page::KeyCache::default().lookup(adapter, |_| None));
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
            assert_eq!(
                result,
                Some(Ok("Done".into())),
                "{provider}, locked={locked}"
            );
            server.await.unwrap();
        }
    }
}

fn fields(provider: RewriteChoice) -> gram::config::RewriteFields {
    gram::config::RewriteFields {
        provider,
        endpoint: String::new(),
        model: String::new(),
        idle_minutes: 15,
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
    .await
    .unwrap();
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
    .await
    .unwrap();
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
    .await
    .unwrap();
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
    .await
    .unwrap();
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
    .await
    .unwrap();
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
