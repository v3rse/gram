use std::path::PathBuf;

use gram::host::paths;

#[test]
fn configuration_uses_the_hosts_directory_policy() {
    let path = paths::config_path_from(Some("/xdg/config".into()), Some("/user".into()));
    #[cfg(target_os = "linux")]
    let expected = "/xdg/config/gram/config.toml";
    #[cfg(target_os = "macos")]
    let expected = "/user/.config/gram/config.toml";
    assert_eq!(path, Some(PathBuf::from(expected)));

    let secrets = paths::secrets_path_from(Some("/xdg/config".into()), Some("/user".into()));
    #[cfg(target_os = "linux")]
    let expected_secrets = "/xdg/config/gram/secrets";
    #[cfg(target_os = "macos")]
    let expected_secrets = "/user/.config/gram/secrets";
    assert_eq!(secrets, Some(PathBuf::from(expected_secrets)));
}

#[test]
fn configuration_rejects_relative_paths() {
    assert_eq!(
        paths::config_path_from(Some("relative".into()), Some("relative".into())),
        None
    );
    assert_eq!(
        paths::config_path_from(Some("relative".into()), Some("/user".into())),
        Some(PathBuf::from("/user/.config/gram/config.toml"))
    );
}
