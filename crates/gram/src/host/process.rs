//! Child processes that must not outlive gram, such as `llama-server`.

use std::process::Command;

/// Makes the child stop when gram stops, even if gram is killed. On Linux the kernel sends the
/// child `SIGKILL` when its parent dies (`PR_SET_PDEATHSIG`).
#[cfg(target_os = "linux")]
pub fn end_with_parent(command: &mut Command) {
    use std::{io, os::unix::process::CommandExt};

    use rustix::process::{Signal, getpid, getppid, kill_process, set_parent_process_death_signal};

    let parent = getpid();
    // SAFETY: only calls async-signal-safe `prctl` / `getppid` / `kill` wrappers in pre_exec.
    unsafe {
        command.pre_exec(move || {
            set_parent_process_death_signal(Some(Signal::KILL)).map_err(io::Error::from)?;
            // gram died before the signal was armed.
            if getppid() != Some(parent) {
                let _ = kill_process(getpid(), Signal::KILL);
            }
            Ok(())
        });
    }
}

/// macOS has no parent-death signal. A supervisor that ends the child lands in #60; until
/// then the child can outlive a gram that is killed.
#[cfg(target_os = "macos")]
pub fn end_with_parent(_command: &mut Command) {}
