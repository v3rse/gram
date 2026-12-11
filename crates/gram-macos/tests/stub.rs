use futures::executor::block_on;
use gram_core::{
    PlatformAdapter,
    platform::{FieldId, PlatformError},
};
use gram_macos::MacPlatform;

#[test]
fn desktop_operations_fail_closed() {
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
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(
                adapter.keyring_status().await,
                Err(PlatformError::Unsupported)
            );
            assert_eq!(
                adapter.autostart_enabled().await,
                Err(PlatformError::Unsupported)
            );
        }
        #[cfg(target_os = "macos")]
        {
            assert!(adapter.keyring_status().await.is_ok());
            assert!(adapter.autostart_enabled().await.is_ok());
        }
    });
}
