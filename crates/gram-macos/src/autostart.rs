#![cfg(any(target_os = "macos", test))]

//! Launch at login on macOS via `SMAppService.mainAppService`.
//!
//! Registering and unregistering only control whether macOS launches the app bundle at
//! user login; neither launches or stops the running process.

use gram_core::platform::{PlatformError, PlatformResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoginStatus {
    NotRegistered,
    Enabled,
    RequiresApproval,
    NotFound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegisterError {
    AlreadyRegistered,
    Denied,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnregisterError {
    NotFound,
    Failed,
}

pub(crate) trait LoginItemBackend {
    fn status(&self) -> LoginStatus;
    fn register(&self) -> Result<(), RegisterError>;
    fn unregister(&self) -> Result<(), UnregisterError>;
}

pub(crate) fn status_enabled(status: LoginStatus) -> bool {
    matches!(status, LoginStatus::Enabled)
}

pub(crate) fn is_enabled<B: LoginItemBackend>(backend: &B) -> PlatformResult<bool> {
    Ok(status_enabled(backend.status()))
}

pub(crate) fn set_enabled<B: LoginItemBackend>(backend: &B, enabled: bool) -> PlatformResult<()> {
    if enabled {
        if backend.status() == LoginStatus::Enabled {
            return Ok(());
        }
        match backend.register() {
            Ok(()) | Err(RegisterError::AlreadyRegistered) => Ok(()),
            Err(RegisterError::Denied | RegisterError::Failed) => Err(PlatformError::Unavailable),
        }
    } else {
        if matches!(
            backend.status(),
            LoginStatus::NotRegistered | LoginStatus::NotFound
        ) {
            return Ok(());
        }
        match backend.unregister() {
            Ok(()) | Err(UnregisterError::NotFound) => Ok(()),
            Err(UnregisterError::Failed) => Err(PlatformError::Unavailable),
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn login_item_enabled() -> PlatformResult<bool> {
    is_enabled(&macos_login::SystemLoginItem)
}

#[cfg(target_os = "macos")]
pub(crate) fn set_login_item(enabled: bool) -> PlatformResult<()> {
    if !crate::MacPlatform::is_gram_bundle() {
        return if enabled {
            Err(PlatformError::Unsupported)
        } else {
            Ok(())
        };
    }
    set_enabled(&macos_login::SystemLoginItem, enabled)
}

#[cfg(target_os = "macos")]
mod macos_login {
    use objc2::rc::autoreleasepool;
    use objc2_service_management::{
        SMAppService, SMAppServiceStatus, kSMErrorAlreadyRegistered, kSMErrorJobNotFound,
        kSMErrorLaunchDeniedByUser,
    };

    use super::{LoginItemBackend, LoginStatus, RegisterError, UnregisterError};

    pub(crate) struct SystemLoginItem;

    fn map_status(status: SMAppServiceStatus) -> LoginStatus {
        match status {
            SMAppServiceStatus::Enabled => LoginStatus::Enabled,
            SMAppServiceStatus::RequiresApproval => LoginStatus::RequiresApproval,
            SMAppServiceStatus::NotRegistered => LoginStatus::NotRegistered,
            SMAppServiceStatus::NotFound => LoginStatus::NotFound,
            _ => LoginStatus::NotFound,
        }
    }

    impl LoginItemBackend for SystemLoginItem {
        fn status(&self) -> LoginStatus {
            autoreleasepool(|_| {
                // SAFETY: `SMAppService::mainAppService` and `.status()` are standard class/instance
                // queries on the main bundle login item service; any autoreleased object stays
                // scoped to this pool.
                unsafe {
                    let service = SMAppService::mainAppService();
                    map_status(service.status())
                }
            })
        }

        fn register(&self) -> Result<(), RegisterError> {
            autoreleasepool(|_| {
                // SAFETY: `SMAppService::mainAppService` returns a valid `SMAppService` and
                // `registerAndReturnError` populates `NSError` via `objc2`'s out-pointer handling.
                let result = unsafe {
                    let service = SMAppService::mainAppService();
                    service.registerAndReturnError()
                };
                result.map_err(|error| {
                    let code = error.code();
                    if code == kSMErrorAlreadyRegistered as isize {
                        RegisterError::AlreadyRegistered
                    } else if code == kSMErrorLaunchDeniedByUser as isize {
                        RegisterError::Denied
                    } else {
                        RegisterError::Failed
                    }
                })
            })
        }

        fn unregister(&self) -> Result<(), UnregisterError> {
            autoreleasepool(|_| {
                // SAFETY: `SMAppService::mainAppService` returns a valid `SMAppService` and
                // `unregisterAndReturnError` populates `NSError` via `objc2`'s out-pointer handling.
                let result = unsafe {
                    let service = SMAppService::mainAppService();
                    service.unregisterAndReturnError()
                };
                result.map_err(|error| {
                    if error.code() == kSMErrorJobNotFound as isize {
                        UnregisterError::NotFound
                    } else {
                        UnregisterError::Failed
                    }
                })
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    struct FakeState {
        status: LoginStatus,
        register_calls: u32,
        unregister_calls: u32,
        register_result: Result<(), RegisterError>,
        unregister_result: Result<(), UnregisterError>,
    }

    impl Default for FakeState {
        fn default() -> Self {
            Self {
                status: LoginStatus::NotRegistered,
                register_calls: 0,
                unregister_calls: 0,
                register_result: Ok(()),
                unregister_result: Ok(()),
            }
        }
    }

    struct FakeLoginItem(RefCell<FakeState>);

    impl FakeLoginItem {
        fn new(status: LoginStatus) -> Self {
            Self(RefCell::new(FakeState {
                status,
                ..FakeState::default()
            }))
        }
    }

    impl LoginItemBackend for FakeLoginItem {
        fn status(&self) -> LoginStatus {
            self.0.borrow().status
        }

        fn register(&self) -> Result<(), RegisterError> {
            let mut state = self.0.borrow_mut();
            state.register_calls += 1;
            let res = state.register_result;
            if res.is_ok() {
                state.status = LoginStatus::Enabled;
            }
            res
        }

        fn unregister(&self) -> Result<(), UnregisterError> {
            let mut state = self.0.borrow_mut();
            state.unregister_calls += 1;
            let res = state.unregister_result;
            if res.is_ok() {
                state.status = LoginStatus::NotRegistered;
            }
            res
        }
    }

    #[test]
    fn status_maps_enabled_only_when_active() {
        assert!(!status_enabled(LoginStatus::NotRegistered));
        assert!(!status_enabled(LoginStatus::NotFound));
        assert!(!status_enabled(LoginStatus::RequiresApproval));
        assert!(status_enabled(LoginStatus::Enabled));
    }

    #[test]
    fn register_and_unregister_are_symmetric_and_idempotent() {
        let backend = FakeLoginItem::new(LoginStatus::NotRegistered);

        assert!(!is_enabled(&backend).unwrap());
        set_enabled(&backend, false).unwrap();
        assert_eq!(backend.0.borrow().unregister_calls, 0);

        set_enabled(&backend, true).unwrap();
        assert!(is_enabled(&backend).unwrap());
        assert_eq!(backend.0.borrow().register_calls, 1);

        // Enabling again does not re-register.
        set_enabled(&backend, true).unwrap();
        assert_eq!(backend.0.borrow().register_calls, 1);

        set_enabled(&backend, false).unwrap();
        assert!(!is_enabled(&backend).unwrap());
        assert_eq!(backend.0.borrow().unregister_calls, 1);

        // Disabling again does not re-unregister.
        set_enabled(&backend, false).unwrap();
        assert_eq!(backend.0.borrow().unregister_calls, 1);
    }

    #[test]
    fn already_registered_and_job_not_found_are_treated_as_ok() {
        let already = FakeLoginItem::new(LoginStatus::NotRegistered);
        already.0.borrow_mut().register_result = Err(RegisterError::AlreadyRegistered);
        set_enabled(&already, true).unwrap();

        let missing = FakeLoginItem::new(LoginStatus::RequiresApproval);
        missing.0.borrow_mut().unregister_result = Err(UnregisterError::NotFound);
        set_enabled(&missing, false).unwrap();
    }

    #[test]
    fn denied_or_failed_registration_surfaces_unavailable() {
        let denied = FakeLoginItem::new(LoginStatus::NotRegistered);
        denied.0.borrow_mut().register_result = Err(RegisterError::Denied);
        assert_eq!(set_enabled(&denied, true), Err(PlatformError::Unavailable));

        let reg_failed = FakeLoginItem::new(LoginStatus::NotRegistered);
        reg_failed.0.borrow_mut().register_result = Err(RegisterError::Failed);
        assert_eq!(
            set_enabled(&reg_failed, true),
            Err(PlatformError::Unavailable)
        );

        let unreg_failed = FakeLoginItem::new(LoginStatus::Enabled);
        unreg_failed.0.borrow_mut().unregister_result = Err(UnregisterError::Failed);
        assert_eq!(
            set_enabled(&unreg_failed, false),
            Err(PlatformError::Unavailable)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn smappservice_status_and_idempotent_disable_work_without_bundle_panic() {
        let enabled = login_item_enabled().expect("SMAppService status query should not error");
        if !enabled {
            // When not registered (typical for an unbundled test runner), disabling is a safe no-op.
            set_login_item(false).expect("idempotent disable should succeed");
        } else {
            eprintln!("skipping idempotent disable check: main app login item is already enabled");
        }
    }
}
