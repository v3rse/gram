//! Child processes that must not outlive gram, such as `llama-server`.

use std::{
    ffi::OsString,
    io,
    path::PathBuf,
    process::{Command, ExitCode},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
use macos as os;

/// A running child process bound to gram's lifetime. Dropping it stops and reaps the child.
pub struct Child(os::Child);

impl Child {
    /// True once the process has exited, however it ended.
    pub fn has_exited(&mut self) -> bool {
        self.0.has_exited()
    }
}

/// Spawns `command` so it stops when gram exits—including on crash or `SIGKILL`—or when the
/// returned [`Child`] is dropped.
///
/// On Linux this configures `PR_SET_PDEATHSIG` and spawns on a process-lifetime helper thread.
/// On macOS it spawns a small `kqueue` `NOTE_EXIT` supervisor (`gram __supervise-llama`) unless
/// `supervisor` overrides the executable path for tests.
pub async fn spawn_end_with_parent(
    command: Command,
    supervisor: Option<PathBuf>,
) -> io::Result<Child> {
    os::spawn_end_with_parent(command, supervisor)
        .await
        .map(Child)
}

/// Entrypoint for the internal macOS supervisor subcommand (`__supervise-llama`).
pub fn run_supervisor(args: &[OsString]) -> ExitCode {
    os::run_supervisor(args)
}

/// Whether a process with this id exists. It may belong to another user.
pub fn is_running(pid: u32) -> bool {
    os::is_running(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_running_and_an_impossible_id_is_not() {
        assert!(is_running(std::process::id()));
        assert!(!is_running(u32::MAX));
        assert!(!is_running(0));
    }
}
