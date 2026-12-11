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

/// Whether a process with this id exists. It may belong to another user.
#[cfg(target_os = "linux")]
pub fn is_running(pid: u32) -> bool {
    std::path::Path::new("/proc").join(pid.to_string()).exists()
}

/// Whether a process with this id exists. It may belong to another user. Signal 0 only asks
/// the kernel; nothing is sent.
#[cfg(target_os = "macos")]
pub fn is_running(pid: u32) -> bool {
    use rustix::{io::Errno, process};

    // `kill` treats 0 and negative ids as process groups. `try_from` and `from_raw` leave
    // only a positive id, which names one process.
    let Some(pid) = i32::try_from(pid).ok().and_then(process::Pid::from_raw) else {
        return false;
    };
    matches!(process::test_kill_process(pid), Ok(()) | Err(Errno::PERM))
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
