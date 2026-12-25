use gram_core::platform::PlatformError;
use gram_macos::MacPlatform;

#[cfg(not(target_os = "macos"))]
#[test]
fn non_macos_connect_fails_closed() {
    use futures::executor::block_on;
    use gram_core::{PlatformAdapter, platform::FieldId};

    assert!(matches!(
        MacPlatform::connect(),
        Err(PlatformError::Unsupported)
    ));
    let adapter = MacPlatform::default();
    let field = FieldId("fixture".into());

    block_on(async {
        assert!(matches!(
            adapter.focus().await,
            Err(PlatformError::Unsupported)
        ));
        assert!(matches!(
            adapter.read(&field).await,
            Err(PlatformError::Unsupported)
        ));
        assert!(matches!(
            adapter.watch().await,
            Err(PlatformError::Unsupported)
        ));
        assert_eq!(
            adapter.can_catch_keys(&field).await,
            Err(PlatformError::Unsupported)
        );
        assert_eq!(
            adapter.keyring_status().await,
            Err(PlatformError::Unsupported)
        );
        assert_eq!(
            adapter.autostart_enabled().await,
            Err(PlatformError::Unsupported)
        );
        assert_eq!(adapter.setup_steps().await, Err(PlatformError::Unsupported));
        assert_eq!(adapter.undo_label(), "Cmd+Z");
    });
}

#[cfg(target_os = "macos")]
#[test]
fn unimplemented_desktop_operations_fail_closed() {
    use std::time::Instant;

    use futures::executor::block_on;
    use gram_core::{
        CaughtKey, PlatformAdapter,
        platform::{FieldId, LocateTarget, SetupStatus},
    };
    use gram_macos::ACCESSIBILITY;

    let adapter = MacPlatform::connect().expect("MacPlatform::connect succeeds on macOS");
    let field = FieldId("fixture".into());

    block_on(async {
        // Geometry and the watch are built (#36): an unknown field fails closed as moved
        // focus, and a watch opens without a fixture.
        assert_eq!(
            adapter.locate(&field, LocateTarget::Field).await.err(),
            Some(PlatformError::Changed)
        );
        assert!(adapter.watch().await.is_ok());
        assert_eq!(adapter.can_catch_keys(&field).await, Ok(false));
        assert!(matches!(
            adapter
                .catch_keys(&field, &[CaughtKey::Escape], Some(Instant::now()))
                .await,
            Err(PlatformError::Unsupported)
        ));
        assert!(matches!(
            adapter.catch_keys(&field, &[CaughtKey::Undo], None).await,
            Err(PlatformError::Unsupported)
        ));
        assert!(matches!(
            adapter
                .catch_keys(&field, &[CaughtKey::Undo], Some(Instant::now()))
                .await,
            Err(PlatformError::Changed)
        ));
        #[cfg(not(feature = "local-only"))]
        assert!(adapter.keyring_status().await.is_ok());
        assert!(adapter.autostart_enabled().await.is_ok());
        let steps = adapter.setup_steps().await.unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].id, ACCESSIBILITY);
        let status = adapter.check_setup(ACCESSIBILITY).await.unwrap();
        if MacPlatform::is_process_trusted() {
            assert_eq!(status, SetupStatus::Ready { warning: None });
        } else {
            assert!(matches!(status, SetupStatus::NeedsFix { .. }));
        }
        assert_eq!(
            adapter.check_setup("unknown").await,
            Err(PlatformError::Unsupported)
        );
        assert_eq!(adapter.undo_label(), "Cmd+Z");
    });
}
