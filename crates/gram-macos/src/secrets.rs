//! API keys on macOS: the login Keychain when it answers, otherwise a `0600` file.
//!
//! Generic password items use [`KEYCHAIN_SERVICE`] (matching `CFBundleIdentifier` in
//! `packaging/macos/Info.plist`) and the provider id as the account. Secret values are
//! never logged or included in errors.

/// Keychain `kSecAttrService` tied to `packaging/macos/Info.plist`'s `CFBundleIdentifier`.
pub const KEYCHAIN_SERVICE: &str = "io.github.v3rse.gram";

#[cfg(any(target_os = "macos", test))]
mod inner {
    use std::{
        collections::BTreeMap,
        fs,
        io::{self, Write},
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };

    use gram_core::platform::{KeyringStatus, PlatformError, PlatformResult, SecretStore};

    use super::KEYCHAIN_SERVICE;

    pub(crate) trait KeychainBackend: Send + Sync {
        fn status(&self) -> PlatformResult<KeyringStatus>;
        fn store(&self, service: &str, account: &str, value: &str) -> PlatformResult<()>;
        fn read(&self, service: &str, account: &str) -> PlatformResult<Option<String>>;
        #[allow(dead_code)]
        fn delete(&self, service: &str, account: &str) -> PlatformResult<()>;
    }

    /// Keychain plus the optional `0600` file fallback path supplied by the host.
    pub(crate) struct HostSecrets<K> {
        service: String,
        file: Option<PathBuf>,
        keychain: K,
    }

    impl<K: KeychainBackend> HostSecrets<K> {
        pub(crate) fn new(service: impl Into<String>, file: Option<PathBuf>, keychain: K) -> Self {
            Self {
                service: service.into(),
                file,
                keychain,
            }
        }

        pub(crate) fn status(&self) -> PlatformResult<KeyringStatus> {
            self.keychain.status()
        }

        pub(crate) fn store(
            &self,
            store: SecretStore,
            id: &str,
            value: &str,
        ) -> PlatformResult<()> {
            if id.trim().is_empty() {
                return Err(PlatformError::Unavailable);
            }
            match store {
                SecretStore::Keyring => self.keychain.store(&self.service, id, value),
                SecretStore::File => store_file(
                    self.file.as_deref().ok_or(PlatformError::Unavailable)?,
                    id,
                    value,
                ),
            }
        }

        pub(crate) fn read(&self, store: SecretStore, id: &str) -> PlatformResult<Option<String>> {
            if id.trim().is_empty() {
                return Err(PlatformError::Unavailable);
            }
            match store {
                SecretStore::Keyring => self.keychain.read(&self.service, id),
                SecretStore::File => {
                    read_file(self.file.as_deref().ok_or(PlatformError::Unavailable)?, id)
                }
            }
        }

        #[allow(dead_code)]
        pub(crate) fn delete(&self, store: SecretStore, id: &str) -> PlatformResult<()> {
            if id.trim().is_empty() {
                return Err(PlatformError::Unavailable);
            }
            match store {
                SecretStore::Keyring => self.keychain.delete(&self.service, id),
                SecretStore::File => {
                    delete_file(self.file.as_deref().ok_or(PlatformError::Unavailable)?, id)
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn for_app(file: Option<PathBuf>) -> HostSecrets<SystemKeychain> {
        HostSecrets::new(KEYCHAIN_SERVICE, file, SystemKeychain)
    }

    #[cfg(target_os = "macos")]
    pub(crate) struct SystemKeychain;

    #[cfg(target_os = "macos")]
    mod macos_keychain {
        use core_foundation::{
            base::{CFType, TCFType},
            boolean::CFBoolean,
            data::CFData,
            dictionary::CFDictionary,
            string::CFString,
        };
        use core_foundation_sys::{
            base::{CFGetTypeID, CFRelease, CFTypeRef, OSStatus},
            data::CFDataRef,
        };
        use gram_core::platform::{KeyringStatus, PlatformError, PlatformResult};
        use security_framework::os::macos::keychain::SecKeychain;
        use security_framework_sys::{
            base::{errSecAuthFailed, errSecDuplicateItem, errSecItemNotFound, errSecSuccess},
            item::{
                kSecAttrAccount, kSecAttrLabel, kSecAttrService, kSecClass,
                kSecClassGenericPassword, kSecMatchLimit, kSecMatchLimitAll, kSecReturnData,
                kSecValueData,
            },
            keychain_item::{SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate},
        };

        use super::{KeychainBackend, SystemKeychain};

        const ERR_SEC_USER_CANCELED: OSStatus = -128;
        const ERR_SEC_AUTH_FAILED: OSStatus = errSecAuthFailed;
        const ERR_SEC_NOT_AVAILABLE: OSStatus = -25291;
        const ERR_SEC_NO_SUCH_KEYCHAIN: OSStatus = -25294;
        const ERR_SEC_NO_DEFAULT_KEYCHAIN: OSStatus = -25307;
        const ERR_SEC_INTERACTION_NOT_ALLOWED: OSStatus = -25308;

        fn map_sec_error(status: OSStatus) -> PlatformError {
            match status {
                ERR_SEC_AUTH_FAILED | ERR_SEC_INTERACTION_NOT_ALLOWED | ERR_SEC_USER_CANCELED => {
                    PlatformError::KeyringLocked
                }
                ERR_SEC_NOT_AVAILABLE | ERR_SEC_NO_SUCH_KEYCHAIN | ERR_SEC_NO_DEFAULT_KEYCHAIN => {
                    PlatformError::KeyringUnavailable
                }
                _ => PlatformError::Unavailable,
            }
        }

        fn service_query(service: &str) -> Vec<(CFString, CFType)> {
            // SAFETY: these are static CoreFoundation constants from Security.framework.
            unsafe {
                vec![
                    (
                        CFString::wrap_under_get_rule(kSecClass),
                        CFString::wrap_under_get_rule(kSecClassGenericPassword).into_CFType(),
                    ),
                    (
                        CFString::wrap_under_get_rule(kSecAttrService),
                        CFString::new(service).into_CFType(),
                    ),
                ]
            }
        }

        fn base_query(service: &str, account: &str) -> Vec<(CFString, CFType)> {
            let mut query = service_query(service);
            // SAFETY: this is a static CoreFoundation constant from Security.framework.
            query.push((
                unsafe { CFString::wrap_under_get_rule(kSecAttrAccount) },
                CFString::new(account).into_CFType(),
            ));
            query
        }

        pub(in crate::secrets) fn delete_service(service: &str) -> PlatformResult<()> {
            let mut query = service_query(service);
            // SAFETY: these are static CoreFoundation constants from Security.framework.
            unsafe {
                query.push((
                    CFString::wrap_under_get_rule(kSecMatchLimit),
                    CFString::wrap_under_get_rule(kSecMatchLimitAll).into_CFType(),
                ));
            }
            delete_matching(&query)
        }

        fn delete_matching(query: &[(CFString, CFType)]) -> PlatformResult<()> {
            let query = CFDictionary::from_CFType_pairs(query);
            // SAFETY: `query` is a valid dictionary. No data or reference is requested.
            let status = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
            if status == errSecSuccess || status == errSecItemNotFound {
                Ok(())
            } else {
                Err(map_sec_error(status))
            }
        }

        fn label_pair(account: &str) -> (CFString, CFType) {
            // SAFETY: `kSecAttrLabel` is a static CoreFoundation constant from Security.framework.
            unsafe {
                (
                    CFString::wrap_under_get_rule(kSecAttrLabel),
                    CFString::new(&format!("gram {account}")).into_CFType(),
                )
            }
        }

        fn value_pair(value: &str) -> (CFString, CFType) {
            // SAFETY: `kSecValueData` is a static CoreFoundation constant from Security.framework.
            unsafe {
                (
                    CFString::wrap_under_get_rule(kSecValueData),
                    CFData::from_buffer(value.as_bytes()).into_CFType(),
                )
            }
        }

        impl KeychainBackend for SystemKeychain {
            fn status(&self) -> PlatformResult<KeyringStatus> {
                match SecKeychain::default() {
                    Ok(_) => Ok(KeyringStatus {
                        available: true,
                        no_password: None,
                    }),
                    Err(error) => {
                        // Checking the default keychain handle must not prompt for a password.
                        let _ = error.code();
                        Ok(KeyringStatus {
                            available: false,
                            no_password: None,
                        })
                    }
                }
            }

            fn store(&self, service: &str, account: &str, value: &str) -> PlatformResult<()> {
                let query = base_query(service, account);
                let mut add = query.clone();
                add.push(label_pair(account));
                add.push(value_pair(value));

                let add_dict = CFDictionary::from_CFType_pairs(&add);
                // SAFETY: `add_dict` is a valid CFDictionary; passing null for `result` requests no
                // retained item reference back.
                let status =
                    unsafe { SecItemAdd(add_dict.as_concrete_TypeRef(), std::ptr::null_mut()) };
                if status == errSecSuccess {
                    return Ok(());
                }
                if status == errSecDuplicateItem {
                    let query_dict = CFDictionary::from_CFType_pairs(&query);
                    let update_pairs = [label_pair(account), value_pair(value)];
                    let update_dict = CFDictionary::from_CFType_pairs(&update_pairs);
                    // SAFETY: `query_dict` and `update_dict` are valid CFDictionaries.
                    let update_status = unsafe {
                        SecItemUpdate(
                            query_dict.as_concrete_TypeRef(),
                            update_dict.as_concrete_TypeRef(),
                        )
                    };
                    return if update_status == errSecSuccess {
                        Ok(())
                    } else {
                        Err(map_sec_error(update_status))
                    };
                }
                Err(map_sec_error(status))
            }

            fn read(&self, service: &str, account: &str) -> PlatformResult<Option<String>> {
                let mut query = base_query(service, account);
                // SAFETY: `kSecReturnData` is a static CoreFoundation constant from Security.framework.
                unsafe {
                    query.push((
                        CFString::wrap_under_get_rule(kSecReturnData),
                        CFBoolean::true_value().into_CFType(),
                    ));
                }
                let query_dict = CFDictionary::from_CFType_pairs(&query);
                let mut ret: CFTypeRef = std::ptr::null();
                // SAFETY: `query_dict` is a valid CFDictionary and `ret` is a stack out-pointer.
                let status =
                    unsafe { SecItemCopyMatching(query_dict.as_concrete_TypeRef(), &mut ret) };
                if status == errSecItemNotFound {
                    if !ret.is_null() {
                        // SAFETY: defensive release if Security.framework ever populated `ret`.
                        unsafe { CFRelease(ret) };
                    }
                    return Ok(None);
                }
                if status != errSecSuccess {
                    if !ret.is_null() {
                        // SAFETY: release any returned CF object on failure.
                        unsafe { CFRelease(ret) };
                    }
                    return Err(map_sec_error(status));
                }
                if ret.is_null() {
                    return Err(PlatformError::Unavailable);
                }
                // SAFETY: `ret` is a non-null CoreFoundation reference owned by us per Create Rule.
                let is_data = unsafe { CFGetTypeID(ret) == CFData::type_id() };
                if !is_data {
                    // SAFETY: `ret` is owned per Create Rule and is not CFData.
                    unsafe { CFRelease(ret) };
                    return Err(PlatformError::Unavailable);
                }
                // SAFETY: `ret` has `CFData` type ID and follows the CoreFoundation Create Rule.
                let data = unsafe { CFData::wrap_under_create_rule(ret as CFDataRef) };
                let bytes = data.bytes().to_vec();
                String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|_| PlatformError::Unavailable)
            }

            fn delete(&self, service: &str, account: &str) -> PlatformResult<()> {
                delete_matching(&base_query(service, account))
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn clear_keychain() -> PlatformResult<()> {
        macos_keychain::delete_service(KEYCHAIN_SERVICE)
    }

    fn store_file(path: &Path, id: &str, value: &str) -> PlatformResult<()> {
        let _lock = gram_core::lock_parent(path).map_err(|_| PlatformError::Unavailable)?;
        let mut map = load_map(path)?;
        map.insert(id.to_owned(), value.to_owned());
        write_map(path, &map)
    }

    fn read_file(path: &Path, id: &str) -> PlatformResult<Option<String>> {
        Ok(load_map(path)?.remove(id))
    }

    #[allow(dead_code)]
    fn delete_file(path: &Path, id: &str) -> PlatformResult<()> {
        let _lock = gram_core::lock_parent(path).map_err(|_| PlatformError::Unavailable)?;
        let mut map = load_map(path)?;
        if map.remove(id).is_none() {
            return Ok(());
        }
        write_map(path, &map)
    }

    fn load_map(path: &Path) -> PlatformResult<BTreeMap<String, String>> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| PlatformError::Unavailable),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(PlatformError::Unavailable),
        }
    }

    fn write_map(path: &Path, map: &BTreeMap<String, String>) -> PlatformResult<()> {
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(|_| PlatformError::Unavailable)?;
        for _ in 0..8 {
            let tmp = unique_temp(dir, path);
            match write_temp(&tmp, path, map) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => {
                    let _ = fs::remove_file(&tmp);
                    return Err(PlatformError::Unavailable);
                }
            }
        }
        Err(PlatformError::Unavailable)
    }

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp(dir: &Path, path: &Path) -> PathBuf {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("secrets");
        let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()))
    }

    fn write_temp(tmp: &Path, path: &Path, map: &BTreeMap<String, String>) -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(tmp)?;
        let bytes = serde_json::to_vec(map).map_err(io::Error::other)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(tmp, path)?;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(0o600);
        fs::set_permissions(path, permissions)
    }

    #[cfg(test)]
    mod tests {
        use std::{
            collections::HashMap,
            sync::{Arc, Mutex},
        };

        use futures::executor::block_on;
        use gram_core::{
            ApiKeys, KeyPlace, KeyedProvider, PlatformAdapter, SecretError,
            platform::{
                AppIdentity, EventStream, FieldGeometry, FieldId, Focus, GuardedReplace,
                LocateTarget, ReplaceOutcome, ScreenRect, SetupError, SetupStatus, SetupStep,
                TextSnapshot, VerifiedBuild,
            },
            {HotkeyPolicy, Invalidation, Trigger},
        };

        use super::*;

        const SECRET_A: &str = "sk-macos-test-secret-do-not-log";
        const SECRET_B: &str = "sk-macos-updated-secret-do-not-log";

        struct Scratch(PathBuf);

        impl Scratch {
            fn new() -> Self {
                static NEXT: AtomicU64 = AtomicU64::new(0);
                let path = std::env::temp_dir().join(format!(
                    "gram-macos-sec-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                fs::create_dir_all(&path).unwrap();
                Self(path)
            }

            fn path(&self) -> &Path {
                &self.0
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        #[derive(Default)]
        struct FakeState {
            available: bool,
            locked: bool,
            items: HashMap<(String, String), String>,
        }

        #[derive(Clone, Default)]
        struct FakeKeychain(Arc<Mutex<FakeState>>);

        impl FakeKeychain {
            fn unlocked() -> Self {
                Self(Arc::new(Mutex::new(FakeState {
                    available: true,
                    locked: false,
                    items: HashMap::new(),
                })))
            }
        }

        impl KeychainBackend for FakeKeychain {
            fn status(&self) -> PlatformResult<KeyringStatus> {
                let state = self.0.lock().unwrap();
                Ok(KeyringStatus {
                    available: state.available,
                    no_password: None,
                })
            }

            fn store(&self, service: &str, account: &str, value: &str) -> PlatformResult<()> {
                let mut state = self.0.lock().unwrap();
                if !state.available {
                    return Err(PlatformError::KeyringUnavailable);
                }
                if state.locked {
                    return Err(PlatformError::KeyringLocked);
                }
                state
                    .items
                    .insert((service.to_owned(), account.to_owned()), value.to_owned());
                Ok(())
            }

            fn read(&self, service: &str, account: &str) -> PlatformResult<Option<String>> {
                let state = self.0.lock().unwrap();
                if !state.available {
                    return Err(PlatformError::KeyringUnavailable);
                }
                if state.locked {
                    return Err(PlatformError::KeyringLocked);
                }
                Ok(state
                    .items
                    .get(&(service.to_owned(), account.to_owned()))
                    .cloned())
            }

            fn delete(&self, service: &str, account: &str) -> PlatformResult<()> {
                let mut state = self.0.lock().unwrap();
                if !state.available {
                    return Err(PlatformError::KeyringUnavailable);
                }
                if state.locked {
                    return Err(PlatformError::KeyringLocked);
                }
                state
                    .items
                    .remove(&(service.to_owned(), account.to_owned()));
                Ok(())
            }
        }

        struct SecretsAdapter(Arc<HostSecrets<FakeKeychain>>);

        impl PlatformAdapter for SecretsAdapter {
            async fn read(&self, _: &FieldId) -> PlatformResult<TextSnapshot> {
                Err(PlatformError::Unsupported)
            }
            async fn locate(&self, _: &FieldId, _: LocateTarget) -> PlatformResult<FieldGeometry> {
                Err(PlatformError::Unsupported)
            }
            async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
                Err(PlatformError::Unsupported)
            }
            async fn replace(&self, _: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
                Err(PlatformError::Unsupported)
            }
            async fn watch(&self) -> PlatformResult<EventStream<Invalidation>> {
                Err(PlatformError::Unsupported)
            }
            async fn setup_steps(&self) -> PlatformResult<Vec<SetupStep>> {
                Err(PlatformError::Unsupported)
            }
            async fn check_setup(&self, _: &str) -> PlatformResult<SetupStatus> {
                Err(PlatformError::Unsupported)
            }
            async fn fix_setup(&self, _: &str) -> Result<(), SetupError> {
                Err(PlatformError::Unsupported.into())
            }
            async fn reset_setup(&self, _: &str) -> Result<(), SetupError> {
                Err(PlatformError::Unsupported.into())
            }
            fn hotkey_policy(&self) -> HotkeyPolicy {
                crate::hotkey_policy()
            }
            async fn bind_label(&self, _: Trigger) -> PlatformResult<String> {
                Err(PlatformError::Unsupported)
            }
            fn undo_label(&self) -> String {
                "Cmd+Z".into()
            }
            async fn can_catch_keys(&self, _: &FieldId) -> PlatformResult<bool> {
                Err(PlatformError::Unsupported)
            }
            async fn catch_keys(
                &self,
                _: &FieldId,
                _: &[gram_core::CaughtKey],
                _: Option<std::time::Instant>,
            ) -> PlatformResult<EventStream<gram_core::CaughtKey>> {
                Err(PlatformError::Unsupported)
            }
            async fn focused_app(&self) -> PlatformResult<Option<AppIdentity>> {
                Err(PlatformError::Unsupported)
            }
            async fn focus(&self) -> PlatformResult<Option<Focus>> {
                Err(PlatformError::Unsupported)
            }
            async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
                Err(PlatformError::Unsupported)
            }
            async fn keyring_status(&self) -> PlatformResult<KeyringStatus> {
                self.0.status()
            }
            async fn store_secret(
                &self,
                store: SecretStore,
                id: &str,
                value: &str,
            ) -> PlatformResult<()> {
                self.0.store(store, id, value)
            }
            async fn read_secret(
                &self,
                store: SecretStore,
                id: &str,
            ) -> PlatformResult<Option<String>> {
                self.0.read(store, id)
            }
            async fn autostart_enabled(&self) -> PlatformResult<bool> {
                Err(PlatformError::Unsupported)
            }
            async fn set_autostart(&self, _: bool) -> PlatformResult<()> {
                Err(PlatformError::Unsupported)
            }
            async fn install_and_restart(&self, _: &VerifiedBuild) -> PlatformResult<()> {
                Err(PlatformError::Unsupported)
            }
        }

        #[test]
        fn keychain_service_matches_bundle_identifier() {
            let plist = fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/macos/Info.plist"),
            )
            .expect("read packaging/macos/Info.plist");
            let (_, rest) = plist
                .split_once("<key>CFBundleIdentifier</key>")
                .expect("CFBundleIdentifier key");
            let id = rest
                .trim_start()
                .strip_prefix("<string>")
                .and_then(|s| s.split_once("</string>"))
                .map(|(v, _)| v)
                .expect("CFBundleIdentifier string");
            assert_eq!(KEYCHAIN_SERVICE, id);
        }

        #[test]
        fn keychain_stores_updates_reads_and_deletes_without_writing_file() {
            let scratch = Scratch::new();
            let file = scratch.path().join("secrets");
            let keychain = FakeKeychain::unlocked();
            let host = HostSecrets::new(KEYCHAIN_SERVICE, Some(file.clone()), keychain.clone());

            assert_eq!(
                host.status().unwrap(),
                KeyringStatus {
                    available: true,
                    no_password: None
                }
            );
            host.store(SecretStore::Keyring, "openai", SECRET_A)
                .unwrap();
            assert_eq!(
                host.read(SecretStore::Keyring, "openai")
                    .unwrap()
                    .as_deref(),
                Some(SECRET_A)
            );
            assert!(
                !file.exists(),
                "keychain store must not write plaintext file"
            );

            host.store(SecretStore::Keyring, "openai", SECRET_B)
                .unwrap();
            assert_eq!(
                host.read(SecretStore::Keyring, "openai")
                    .unwrap()
                    .as_deref(),
                Some(SECRET_B)
            );

            host.delete(SecretStore::Keyring, "openai").unwrap();
            assert_eq!(host.read(SecretStore::Keyring, "openai").unwrap(), None);
        }

        #[test]
        fn locked_keychain_never_falls_back_to_file_or_leaks_secret() {
            let scratch = Scratch::new();
            let file = scratch.path().join("secrets");
            let keychain = FakeKeychain::unlocked();
            keychain.0.lock().unwrap().locked = true;
            let host = Arc::new(HostSecrets::new(
                KEYCHAIN_SERVICE,
                Some(file.clone()),
                keychain,
            ));
            let keys = ApiKeys::new(SecretsAdapter(host));

            let err = block_on(keys.store_with_file_consent(KeyedProvider::OpenAi, SECRET_A, true))
                .unwrap_err();
            assert!(matches!(
                err,
                SecretError::Platform(PlatformError::KeyringLocked)
            ));
            assert!(!err.to_string().contains(SECRET_A));
            assert!(!file.exists());
            assert_eq!(
                block_on(keys.stored(KeyedProvider::OpenAi)),
                Err(PlatformError::KeyringLocked)
            );
        }

        #[test]
        fn unavailable_keychain_requires_consent_then_writes_0600_secrets_file() {
            let scratch = Scratch::new();
            let file = scratch.path().join("nested/secrets");
            let keychain = FakeKeychain::default();
            let host = Arc::new(HostSecrets::new(
                KEYCHAIN_SERVICE,
                Some(file.clone()),
                keychain,
            ));
            let keys = ApiKeys::new(SecretsAdapter(Arc::clone(&host)));

            let err = block_on(keys.store(KeyedProvider::Anthropic, SECRET_A)).unwrap_err();
            assert!(matches!(err, SecretError::FileConsentRequired));
            assert!(!file.exists());

            let report =
                block_on(keys.store_with_file_consent(KeyedProvider::Anthropic, SECRET_A, true))
                    .unwrap();
            assert_eq!(report.place, KeyPlace::File);
            assert!(!format!("{report:?}").contains(SECRET_A));

            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            assert_eq!(
                block_on(keys.stored(KeyedProvider::Anthropic))
                    .unwrap()
                    .as_deref(),
                Some(SECRET_A)
            );

            host.delete(SecretStore::File, "anthropic").unwrap();
            assert_eq!(
                block_on(keys.stored(KeyedProvider::Anthropic)).unwrap(),
                None
            );
        }

        #[test]
        fn file_store_without_configured_path_fails_closed() {
            let host = HostSecrets::new(KEYCHAIN_SERVICE, None, FakeKeychain::default());
            assert_eq!(
                host.store(SecretStore::File, "openai", SECRET_A),
                Err(PlatformError::Unavailable)
            );
            assert_eq!(
                host.read(SecretStore::File, "openai"),
                Err(PlatformError::Unavailable)
            );
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn macos_keychain_roundtrip_update_and_delete() {
            use security_framework::os::macos::keychain::SecKeychain;

            let Ok(_no_ui) = SecKeychain::disable_user_interaction() else {
                eprintln!("skipping macos keychain test: cannot disable user interaction");
                return;
            };
            let service = format!("{KEYCHAIN_SERVICE}.test.{}", std::process::id());
            let host = HostSecrets::new(service.clone(), None, SystemKeychain);
            let status = host.status().unwrap();
            if !status.available {
                eprintln!("skipping macos keychain test: no default login keychain on runner");
                return;
            }

            struct Cleanup {
                service: String,
            }
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = macos_keychain::delete_service(&self.service);
                    let _ = macos_keychain::delete_service(&format!("{}.other", self.service));
                }
            }
            let _cleanup = Cleanup {
                service: service.clone(),
            };

            match host.store(SecretStore::Keyring, "openai", SECRET_A) {
                Ok(()) => {}
                Err(PlatformError::KeyringLocked | PlatformError::KeyringUnavailable) => {
                    eprintln!(
                        "skipping macos keychain test: default login keychain is locked or unavailable"
                    );
                    return;
                }
                Err(other) => panic!("unexpected keychain store error: {other:?}"),
            }

            assert_eq!(
                host.read(SecretStore::Keyring, "openai")
                    .unwrap()
                    .as_deref(),
                Some(SECRET_A)
            );
            host.store(SecretStore::Keyring, "openai", SECRET_B)
                .unwrap();
            assert_eq!(
                host.read(SecretStore::Keyring, "openai")
                    .unwrap()
                    .as_deref(),
                Some(SECRET_B)
            );
            host.delete(SecretStore::Keyring, "openai").unwrap();
            assert_eq!(host.read(SecretStore::Keyring, "openai").unwrap(), None);

            let other = HostSecrets::new(format!("{service}.other"), None, SystemKeychain);
            other
                .store(SecretStore::Keyring, "openai", SECRET_A)
                .unwrap();
            for id in ["openai", "legacy-provider"] {
                SystemKeychain.store(&service, id, SECRET_B).unwrap();
            }
            macos_keychain::delete_service(&service).unwrap();
            macos_keychain::delete_service(&service).unwrap();
            for id in ["openai", "legacy-provider"] {
                assert_eq!(SystemKeychain.read(&service, id).unwrap(), None);
            }
            assert_eq!(
                other
                    .read(SecretStore::Keyring, "openai")
                    .unwrap()
                    .as_deref(),
                Some(SECRET_A)
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use inner::{clear_keychain, for_app};
