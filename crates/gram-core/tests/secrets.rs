#![cfg(not(feature = "local-only"))]
//! API key storage through the fake platform adapter (GRAM-42).
//!
//! The fake keyring is memory inside the adapter. These tests never touch a real keyring.

use futures::executor::block_on;
use gram_core::platform::SecretStore;
use gram_core::testing::FakePlatformAdapter;
use gram_core::{
    ApiKeys, FILE_WARNING, KEYRING_STORED, KeyPlace, KeyedProvider, NO_PASSWORD_NOTE, SecretError,
    prefer_env,
};

const KEY: &str = "sk-test-key-not-a-real-credential";
const OTHER: &str = "sk-other-stored-key";
const CONFIG_KEY: &str = "sk-typed-into-config-toml";

fn open(keyring: bool) -> (ApiKeys<FakePlatformAdapter>, FakePlatformAdapter) {
    let adapter = FakePlatformAdapter::default();
    adapter.set_keyring_available(keyring);
    (ApiKeys::new(adapter.clone()), adapter)
}

#[test]
fn a_key_stored_in_the_keyring_is_read_back() {
    let (keys, adapter) = open(true);
    let report = block_on(keys.store(KeyedProvider::OpenAi, KEY)).unwrap();
    assert!(report.present);
    assert!(!report.read_only);
    assert_eq!(report.place, KeyPlace::Keyring);
    assert_eq!(report.warning, None);
    assert_eq!(
        adapter
            .stored_secret(SecretStore::Keyring, "openai")
            .as_deref(),
        Some(KEY)
    );
    assert_eq!(adapter.stored_secret(SecretStore::File, "openai"), None);
    assert_eq!(
        block_on(keys.resolve(KeyedProvider::OpenAi, None, None))
            .unwrap()
            .as_deref(),
        Some(KEY)
    );
}

#[test]
fn a_missing_keyring_requires_consent_then_warns_and_stores_in_the_file() {
    let (keys, adapter) = open(false);
    let error = block_on(keys.store(KeyedProvider::Anthropic, KEY)).unwrap_err();
    assert!(matches!(error, SecretError::FileConsentRequired));
    assert_eq!(adapter.stored_secret(SecretStore::File, "anthropic"), None);

    let report =
        block_on(keys.store_with_file_consent(KeyedProvider::Anthropic, KEY, true)).unwrap();
    assert_eq!(report.place, KeyPlace::File);
    assert_eq!(report.warning, Some(FILE_WARNING));
    assert!(!report.keyring_available);
    assert!(report.present);
    assert_eq!(
        adapter.stored_secret(SecretStore::Keyring, "anthropic"),
        None
    );
    assert_eq!(
        adapter
            .stored_secret(SecretStore::File, "anthropic")
            .as_deref(),
        Some(KEY)
    );
    let shown = block_on(keys.report(KeyedProvider::Anthropic, false)).unwrap();
    assert_eq!(shown.warning, Some(FILE_WARNING));
    assert_eq!(shown.place, KeyPlace::File);
    assert_eq!(
        block_on(keys.resolve(KeyedProvider::Anthropic, None, None))
            .unwrap()
            .as_deref(),
        Some(KEY)
    );
}

#[test]
fn a_locked_keyring_returns_an_error_and_never_falls_back_to_the_file() {
    use gram_core::platform::PlatformError;

    let (keys, adapter) = open(true);
    adapter.set_keyring_locked(true);
    let error =
        block_on(keys.store_with_file_consent(KeyedProvider::OpenAi, KEY, true)).unwrap_err();
    assert!(matches!(
        error,
        SecretError::Platform(PlatformError::KeyringLocked)
    ));
    assert_eq!(adapter.stored_secret(SecretStore::Keyring, "openai"), None);
    assert_eq!(adapter.stored_secret(SecretStore::File, "openai"), None);
    assert_eq!(
        block_on(keys.stored(KeyedProvider::OpenAi)),
        Err(PlatformError::KeyringLocked)
    );
}

#[test]
fn an_environment_variable_overrides_the_stored_key_and_is_read_only() {
    let (keys, _) = open(true);
    block_on(keys.store(KeyedProvider::OpenAi, OTHER)).unwrap();
    let resolved = block_on(keys.resolve(KeyedProvider::OpenAi, Some(KEY), None)).unwrap();
    assert_eq!(resolved.as_deref(), Some(KEY));
    let report = block_on(keys.report(KeyedProvider::OpenAi, true)).unwrap();
    assert!(report.read_only);
    assert!(report.present);
    assert_eq!(report.place, KeyPlace::Environment);
    assert_eq!(report.warning, None);
    assert!(!format!("{report:?}").contains(KEY));
    assert!(!format!("{report:?}").contains(OTHER));
}

#[test]
fn a_key_typed_into_config_is_ignored() {
    let (keys, _) = open(true);
    block_on(keys.store(KeyedProvider::Google, OTHER)).unwrap();
    let resolved = block_on(keys.resolve(KeyedProvider::Google, None, Some(CONFIG_KEY))).unwrap();
    assert_eq!(resolved.as_deref(), Some(OTHER));
    let only_config =
        block_on(keys.resolve(KeyedProvider::Ollama, None, Some(CONFIG_KEY))).unwrap();
    assert_eq!(only_config, None);
    assert_eq!(
        prefer_env(Some("  "), Some(CONFIG_KEY.into())).as_deref(),
        Some(CONFIG_KEY)
    );
    assert_eq!(
        prefer_env(Some(KEY), Some(OTHER.into())).as_deref(),
        Some(KEY)
    );
}

#[test]
fn a_file_key_is_still_read_after_a_keyring_appears_without_that_key() {
    let (keys, adapter) = open(false);
    block_on(keys.store_with_file_consent(KeyedProvider::OpenAi, KEY, true)).unwrap();
    adapter.set_keyring_available(true);
    assert_eq!(adapter.stored_secret(SecretStore::Keyring, "openai"), None);
    assert_eq!(
        block_on(keys.resolve(KeyedProvider::OpenAi, None, None))
            .unwrap()
            .as_deref(),
        Some(KEY)
    );
    let report = block_on(keys.report(KeyedProvider::OpenAi, false)).unwrap();
    assert!(report.present);
    assert_eq!(report.place, KeyPlace::File);
    assert_eq!(report.warning, Some(FILE_WARNING));
    assert!(!format!("{report:?}").contains(KEY));
}

#[test]
fn a_keyring_with_no_password_adds_a_one_line_note() {
    let (keys, adapter) = open(true);
    adapter.set_keyring_no_password(Some(true));
    let report = block_on(keys.store(KeyedProvider::OpenRouter, KEY)).unwrap();
    assert_eq!(report.note, Some(NO_PASSWORD_NOTE));
    assert_eq!(report.place, KeyPlace::Keyring);
    let unknown = open(true).0;
    let report = block_on(unknown.report(KeyedProvider::OpenAi, false)).unwrap();
    assert_eq!(report.note, None);
}

#[test]
fn reports_and_errors_never_contain_the_key_or_say_encrypted() {
    let (keys, _) = open(true);
    let report = block_on(keys.store(KeyedProvider::LlamaCpp, KEY)).unwrap();
    let text = format!("{report:?} {FILE_WARNING} {KEYRING_STORED} {NO_PASSWORD_NOTE}");
    assert!(!text.contains(KEY));
    assert!(!text.to_lowercase().contains("encrypted"));
    assert_eq!(KEYRING_STORED, "stored in your system keyring");
    let error = block_on(keys.store(KeyedProvider::OpenAi, "   ")).unwrap_err();
    assert!(matches!(error, SecretError::Empty));
    assert!(!error.to_string().contains(KEY));
}
