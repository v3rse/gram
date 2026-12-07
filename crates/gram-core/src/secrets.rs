//! Where an API key comes from.
//!
//! An environment variable wins. Otherwise the key is read from the system keyring.
//! When that item is missing, or no keyring is available, it is read from the file
//! fallback. A key typed into `config.toml` is never used. Nothing here keeps a key
//! in a message or a debug line.

use std::fmt;

use crate::{
    PlatformAdapter,
    platform::{KeyringStatus, PlatformError, SecretStore},
};

/// The line the Settings page shows when a key is in the system keyring.
pub const KEYRING_STORED: &str = "stored in your system keyring";
/// Shown when gram cannot use a keyring and keeps the key in a private file instead.
pub const FILE_WARNING: &str =
    "No system keyring is available. The key is in a file only you can read.";
/// Shown when gram can tell the keyring was created with no password.
pub const NO_PASSWORD_NOTE: &str = "This keyring has no password.";

/// A Provider that takes an API key. The local model and OpenCode do not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyedProvider {
    OpenAi,
    Google,
    OpenRouter,
    Ollama,
    LlamaCpp,
    Anthropic,
}

impl KeyedProvider {
    pub const ALL: [Self; 6] = [
        Self::OpenAi,
        Self::Google,
        Self::OpenRouter,
        Self::Ollama,
        Self::LlamaCpp,
        Self::Anthropic,
    ];

    /// The id used in the keyring and the secrets file. Not a secret.
    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Google => "google",
            Self::OpenRouter => "openrouter",
            Self::Ollama => "ollama",
            Self::LlamaCpp => "llama_cpp",
            Self::Anthropic => "anthropic",
        }
    }

    /// `GRAM_<PROVIDER>_API_KEY`. The name only; the value is never part of this type.
    pub fn env_var(self) -> &'static str {
        match self {
            Self::OpenAi => "GRAM_OPENAI_API_KEY",
            Self::Google => "GRAM_GOOGLE_API_KEY",
            Self::OpenRouter => "GRAM_OPENROUTER_API_KEY",
            Self::Ollama => "GRAM_OLLAMA_API_KEY",
            Self::LlamaCpp => "GRAM_LLAMA_CPP_API_KEY",
            Self::Anthropic => "GRAM_ANTHROPIC_API_KEY",
        }
    }

    pub fn from_env_var(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.env_var() == name)
    }
}

/// Where the key Rewrites will use is coming from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyPlace {
    Missing,
    Environment,
    Keyring,
    File,
}

/// What Settings can say about a key. It never holds the key itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyReport {
    pub present: bool,
    /// An environment variable supplies the key, so Settings cannot change it.
    pub read_only: bool,
    pub place: KeyPlace,
    pub keyring_available: bool,
    pub warning: Option<&'static str>,
    pub note: Option<&'static str>,
}

/// The environment variable wins over a stored key. An empty value does not count.
pub fn prefer_env(env: Option<&str>, stored: Option<String>) -> Option<String> {
    if let Some(key) = env.map(str::trim).filter(|key| !key.is_empty()) {
        return Some(key.to_owned());
    }
    stored.filter(|key| !key.trim().is_empty())
}

#[derive(Debug)]
pub enum SecretError {
    Empty,
    FileConsentRequired,
    Platform(PlatformError),
}

impl fmt::Display for SecretError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("An API key cannot be empty"),
            Self::FileConsentRequired => formatter.write_str(
                "No system keyring is available. Confirm saving the key in a private file instead.",
            ),
            Self::Platform(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for SecretError {}

/// Stores and reads API keys through the platform adapter's Secrets job.
pub struct ApiKeys<P> {
    platform: P,
}

impl<P: PlatformAdapter> ApiKeys<P> {
    pub fn new(platform: P) -> Self {
        Self { platform }
    }

    /// Save a key the user typed into the system keyring.
    /// When no keyring is available, returns [`SecretError::FileConsentRequired`]
    /// instead of silently writing a plaintext file.
    pub async fn store(
        &self,
        provider: KeyedProvider,
        key: &str,
    ) -> Result<KeyReport, SecretError> {
        self.store_with_file_consent(provider, key, false).await
    }

    /// Save a key the user typed. Uses the keyring when available; when no keyring is
    /// present and `allow_file_fallback` is true, stores in the `0600` file fallback
    /// and reports [`FILE_WARNING`]. A locked keyring never falls back to the file.
    pub async fn store_with_file_consent(
        &self,
        provider: KeyedProvider,
        key: &str,
        allow_file_fallback: bool,
    ) -> Result<KeyReport, SecretError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(SecretError::Empty);
        }
        let status = self.status().await.map_err(SecretError::Platform)?;
        if status.available {
            match self
                .platform
                .store_secret(SecretStore::Keyring, provider.id(), key)
                .await
            {
                Ok(()) => return Ok(self.report_for(status, false, true, KeyPlace::Keyring)),
                Err(PlatformError::KeyringLocked) => {
                    return Err(SecretError::Platform(PlatformError::KeyringLocked));
                }
                Err(PlatformError::KeyringUnavailable) => {}
                Err(error) => return Err(SecretError::Platform(error)),
            }
        }
        if !allow_file_fallback {
            return Err(SecretError::FileConsentRequired);
        }
        self.platform
            .store_secret(SecretStore::File, provider.id(), key)
            .await
            .map_err(SecretError::Platform)?;
        Ok(self.report_for(status, false, true, KeyPlace::File))
    }

    /// The key Rewrites should send.
    ///
    /// `env` is the value of `GRAM_<PROVIDER>_API_KEY` when it is set.
    /// `config_key` is a key found in `config.toml`. It is ignored.
    pub async fn resolve(
        &self,
        provider: KeyedProvider,
        env: Option<&str>,
        config_key: Option<&str>,
    ) -> Result<Option<String>, PlatformError> {
        let _ = config_key;
        Ok(prefer_env(env, self.stored(provider).await?))
    }

    /// The key in the keyring, or in the file when the keyring has no item for
    /// this provider or is not available. The environment is not consulted.
    pub async fn stored(&self, provider: KeyedProvider) -> Result<Option<String>, PlatformError> {
        Ok(self.located(provider).await?.0)
    }

    /// Read a key for Rewrite, reporting an unavailable keyring when no fallback exists.
    pub async fn stored_for_rewrite(
        &self,
        provider: KeyedProvider,
    ) -> Result<Option<String>, PlatformError> {
        let (key, _, unavailable) = self.located(provider).await?;
        if key.is_none() && unavailable {
            return Err(PlatformError::KeyringUnavailable);
        }
        Ok(key)
    }

    /// What the Rewrite page can show. `from_env` means the environment variable is set
    /// to a non-empty value. The value itself is not passed in, so it cannot leak here.
    pub async fn report(
        &self,
        provider: KeyedProvider,
        from_env: bool,
    ) -> Result<KeyReport, PlatformError> {
        let status = self.status().await?;
        if from_env {
            return Ok(self.report_for(status, true, true, KeyPlace::Environment));
        }
        let (key, place, _) = self.located(provider).await?;
        let present = key.is_some();
        let place = if present { place } else { KeyPlace::Missing };
        Ok(self.report_for(status, false, present, place))
    }

    /// Where a stored key was found. An empty keyring item falls through to the file.
    async fn located(
        &self,
        provider: KeyedProvider,
    ) -> Result<(Option<String>, KeyPlace, bool), PlatformError> {
        let status = self.status().await?;
        let mut unavailable = !status.available;
        if status.available {
            match self
                .platform
                .read_secret(SecretStore::Keyring, provider.id())
                .await
            {
                Ok(value) => {
                    if let Some(key) = non_empty(value) {
                        return Ok((Some(key), KeyPlace::Keyring, false));
                    }
                }
                Err(PlatformError::KeyringUnavailable) => unavailable = true,
                Err(error) => return Err(error),
            }
        }
        let file = non_empty(
            self.platform
                .read_secret(SecretStore::File, provider.id())
                .await?,
        );
        let place = if file.is_some() {
            KeyPlace::File
        } else {
            KeyPlace::Missing
        };
        Ok((file, place, unavailable))
    }

    async fn status(&self) -> Result<KeyringStatus, PlatformError> {
        self.platform.keyring_status().await
    }

    fn report_for(
        &self,
        status: KeyringStatus,
        read_only: bool,
        present: bool,
        place: KeyPlace,
    ) -> KeyReport {
        let warning =
            (!read_only && (place == KeyPlace::File || !status.available)).then_some(FILE_WARNING);
        let note =
            (status.available && status.no_password == Some(true)).then_some(NO_PASSWORD_NOTE);
        KeyReport {
            present,
            read_only,
            place,
            keyring_available: status.available,
            warning,
            note,
        }
    }
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|key| !key.trim().is_empty())
}
