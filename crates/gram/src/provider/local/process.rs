use std::{ffi::OsString, io, path::PathBuf};

use tempfile::TempDir;

use super::Running;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
use macos as os;

#[cfg(target_os = "macos")]
pub use macos::run_llama_supervisor;

pub(super) struct LaunchSpec {
    pub binary: PathBuf,
    pub args: Vec<OsString>,
    pub socket: PathBuf,
    pub folder: TempDir,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub supervisor: Option<PathBuf>,
}

pub(super) async fn spawn_supervised(spec: LaunchSpec) -> io::Result<Box<dyn Running>> {
    os::spawn_supervised(spec).await
}
