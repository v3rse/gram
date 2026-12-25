//! Locations used by the daemon and CLI.

use std::{env, ffi::OsString, path::PathBuf};

pub const DEFAULT_LAUNCH_AT_LOGIN: bool = cfg!(target_os = "linux");

pub fn config_path_from(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    let base = gram_linux::xdg_dir_from(xdg_config_home, home, ".config");
    #[cfg(target_os = "macos")]
    let base = {
        let _ = xdg_config_home;
        absolute_path(home).map(|home| home.join(".config"))
    };
    base.map(|base| base.join("gram/config.toml"))
}

pub fn config_path() -> Option<PathBuf> {
    config_path_from(env::var_os("XDG_CONFIG_HOME"), env::var_os("HOME"))
}

pub fn secrets_path_from(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    config_path_from(xdg_config_home, home)
        .and_then(|path| path.parent().map(|dir| dir.join("secrets")))
}

#[cfg(not(feature = "local-only"))]
pub fn secrets_path() -> Option<PathBuf> {
    secrets_path_from(env::var_os("XDG_CONFIG_HOME"), env::var_os("HOME"))
}

pub fn data_home() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        gram_linux::xdg_dir("XDG_DATA_HOME", ".local/share")
    }
    #[cfg(target_os = "macos")]
    home().map(|home| home.join("Library/Application Support"))
}

pub fn state_home() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        gram_linux::xdg_dir("XDG_STATE_HOME", ".local/state")
    }
    #[cfg(target_os = "macos")]
    data_home()
}

pub fn log_directory() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        state_home().map(|base| base.join("gram"))
    }
    #[cfg(target_os = "macos")]
    home().map(|home| home.join("Library/Logs/gram"))
}

/// The runtime base. Callers must establish a private directory before creating a socket.
pub fn runtime_home() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        gram_linux::absolute_env("XDG_RUNTIME_DIR")
    }
    #[cfg(target_os = "macos")]
    super::control::directory()
}

pub fn home() -> Option<PathBuf> {
    absolute_path(env::var_os("HOME"))
}

fn absolute_path(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|path| path.is_absolute())
}
