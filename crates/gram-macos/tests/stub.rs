use gram_core::platform::PlatformError;
use gram_macos::MacPlatform;

#[cfg(not(target_os = "macos"))]
#[test]
fn non_macos_connect_fails_closed() {
    assert!(matches!(
        MacPlatform::connect(),
        Err(PlatformError::Unsupported)
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn unimplemented_desktop_operations_fail_closed() {
    use futures::executor::block_on;
    use gram_core::{PlatformAdapter, platform::FieldId};

    let adapter = MacPlatform::connect().expect("MacPlatform::connect succeeds on macOS");
    let field = FieldId("fixture".into());

    block_on(async {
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
