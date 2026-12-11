use std::{
    env,
    ffi::OsString,
    io::{self, PipeWriter},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{self, Command, ExitCode, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};

use tokio::sync::oneshot;

/// Supervised child handle on macOS. Dropping it closes the control pipe and signals the
/// supervisor to terminate the watched child before waiting for the supervisor to exit.
pub(super) struct Child {
    supervisor: process::Child,
    /// Write end of the control pipe; closing it delivers `EV_EOF` to the supervisor's kqueue.
    control: Option<PipeWriter>,
}

impl Child {
    pub(super) fn has_exited(&mut self) -> bool {
        !matches!(self.supervisor.try_wait(), Ok(None))
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.control.take();
        if matches!(self.supervisor.try_wait(), Ok(None))
            && let Ok(pid) = libc::pid_t::try_from(self.supervisor.id())
        {
            // SAFETY: `try_wait` confirmed the supervisor child is still alive and unreaped,
            // so `pid` identifies our supervisor child process.
            unsafe {
                let _ = libc::kill(pid, libc::SIGTERM);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.supervisor.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = self.supervisor.kill();
                    let _ = self.supervisor.wait();
                    return;
                }
                Ok(None) => thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}

pub(super) async fn spawn_end_with_parent(
    command: Command,
    supervisor: Option<PathBuf>,
) -> io::Result<Child> {
    let supervisor_exe = match supervisor {
        Some(path) => path,
        None => env::current_exe()?,
    };
    let (pipe_read, pipe_write) = io::pipe()?;
    let parent_pid = std::process::id();
    let mut supervised = Command::new(&supervisor_exe);
    supervised
        .arg("__supervise-llama")
        .arg(parent_pid.to_string())
        .arg("--")
        .arg(command.get_program())
        .args(command.get_args())
        .stdin(Stdio::from(pipe_read))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = command.get_current_dir() {
        supervised.current_dir(dir);
    }
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => supervised.env(key, value),
            None => supervised.env_remove(key),
        };
    }

    let (reply, result) = oneshot::channel();
    tokio::task::spawn_blocking(move || {
        if reply.is_closed() {
            return;
        }
        // If the launch future was dropped mid-spawn, `send` returns the `Child`
        // and dropping it immediately stops the supervisor and watched child.
        let spawned = supervised.spawn().map(|supervisor| Child {
            supervisor,
            control: Some(pipe_write),
        });
        let _ = reply.send(spawned);
    });

    result.await.map_err(io::Error::other)?
}

pub(super) fn is_running(pid: u32) -> bool {
    use rustix::{io::Errno, process};

    // `kill` treats 0 and negative ids as process groups. `try_from` and `from_raw` leave
    // only a positive id, which names one process.
    let Some(pid) = i32::try_from(pid).ok().and_then(process::Pid::from_raw) else {
        return false;
    };
    matches!(process::test_kill_process(pid), Ok(()) | Err(Errno::PERM))
}

fn current_parent_pid() -> libc::pid_t {
    // SAFETY: `getppid` is always safe and takes no pointer arguments.
    unsafe { libc::getppid() }
}

fn zero_kevent() -> libc::kevent {
    libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: ptr::null_mut(),
    }
}

fn make_kevent(ident: libc::uintptr_t, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: ptr::null_mut(),
    }
}

fn register_event(kq: RawFd, mut event: libc::kevent) -> io::Result<()> {
    event.flags |= libc::EV_RECEIPT;
    let mut receipt = zero_kevent();
    // SAFETY: `kq` is a valid kqueue descriptor and `event`/`receipt` are valid 1-element slices.
    let n = unsafe { libc::kevent(kq, &event, 1, &mut receipt, 1, ptr::null()) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if (receipt.flags & libc::EV_ERROR) != 0 && receipt.data != 0 {
        return Err(io::Error::from_raw_os_error(receipt.data as i32));
    }
    Ok(())
}

fn poll_nonblocking(kq: RawFd) -> io::Result<Option<libc::kevent>> {
    let mut event = zero_kevent();
    let timeout = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `kq` is a valid kqueue descriptor and `event` and `timeout` are valid pointers.
    let n = unsafe { libc::kevent(kq, ptr::null(), 0, &mut event, 1, &timeout) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((n > 0).then_some(event))
}

fn drain_stdin_and_check_eof(available: libc::intptr_t) -> bool {
    if available <= 0 {
        return true;
    }
    let mut buf = [0u8; 64];
    let to_read = (available as usize).min(buf.len());
    // SAFETY: `STDIN_FILENO` is open (passed as the supervisor's control pipe) and `buf` is valid
    // for `to_read` bytes.
    let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), to_read) };
    n <= 0
}

fn kill_and_reap(child: &mut process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Internal macOS supervisor process entrypoint (`gram __supervise-llama <ppid> -- <bin> [args...]`).
///
/// Watches the parent `gram` process via `kqueue` `EVFILT_PROC` (`NOTE_EXIT`) and the control
/// pipe on `stdin`. If `gram` exits for any reason—including `SIGKILL`—or closes the pipe, this
/// supervisor sends `SIGKILL` to the child, reaps it, and exits.
pub(super) fn run_supervisor(args: &[OsString]) -> ExitCode {
    let Some((parent_arg, rest)) = args.split_first() else {
        return ExitCode::FAILURE;
    };
    let Some((separator, child_args)) = rest.split_first() else {
        return ExitCode::FAILURE;
    };
    if separator != "--" {
        return ExitCode::FAILURE;
    }
    let Some((binary, binary_args)) = child_args.split_first() else {
        return ExitCode::FAILURE;
    };
    let Ok(parent_pid) = parent_arg.to_string_lossy().parse::<libc::pid_t>() else {
        return ExitCode::FAILURE;
    };
    if parent_pid <= 1 {
        return ExitCode::FAILURE;
    }

    if current_parent_pid() != parent_pid {
        return ExitCode::SUCCESS;
    }

    // SAFETY: Ignore SIGTERM and SIGINT in the supervisor so `kqueue` `EVFILT_SIGNAL` receives
    // them and tears down the child cleanly; the child resets both to SIG_DFL in `pre_exec`.
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }

    // SAFETY: `kqueue()` takes no arguments and returns a new file descriptor or -1 on error.
    let kq_raw = unsafe { libc::kqueue() };
    if kq_raw < 0 {
        return ExitCode::FAILURE;
    }
    // SAFETY: `kq_raw` is a newly opened kqueue descriptor verified non-negative above.
    let kq = unsafe { OwnedFd::from_raw_fd(kq_raw) };
    let kq_fd = kq.as_raw_fd();

    let parent_ident = parent_pid as libc::uintptr_t;
    let stdin_ident = libc::STDIN_FILENO as libc::uintptr_t;

    if register_event(
        kq_fd,
        make_kevent(
            parent_ident,
            libc::EVFILT_PROC,
            libc::EV_ADD | libc::EV_ENABLE | libc::EV_ONESHOT,
            libc::NOTE_EXIT,
        ),
    )
    .is_err()
    {
        return ExitCode::SUCCESS;
    }
    if register_event(
        kq_fd,
        make_kevent(
            stdin_ident,
            libc::EVFILT_READ,
            libc::EV_ADD | libc::EV_ENABLE,
            0,
        ),
    )
    .is_err()
    {
        return ExitCode::FAILURE;
    }
    for sig in [libc::SIGTERM, libc::SIGINT] {
        let _ = register_event(
            kq_fd,
            make_kevent(
                sig as libc::uintptr_t,
                libc::EVFILT_SIGNAL,
                libc::EV_ADD | libc::EV_ENABLE,
                0,
            ),
        );
    }

    // Re-check after registration to close the fork-to-kqueue TOCTOU window.
    if current_parent_pid() != parent_pid || matches!(poll_nonblocking(kq_fd), Ok(Some(_))) {
        return ExitCode::SUCCESS;
    }

    let mut child_cmd = Command::new(binary);
    child_cmd
        .args(binary_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `pre_exec` only calls async-signal-safe POSIX `signal(2)` to restore default
    // signal handlers before `exec`.
    unsafe {
        child_cmd.pre_exec(|| {
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    let Ok(mut child) = child_cmd.spawn() else {
        return ExitCode::FAILURE;
    };

    let child_ident = child.id() as libc::uintptr_t;
    if let Err(err) = register_event(
        kq_fd,
        make_kevent(
            child_ident,
            libc::EVFILT_PROC,
            libc::EV_ADD | libc::EV_ENABLE | libc::EV_ONESHOT,
            libc::NOTE_EXIT,
        ),
    ) {
        if err.raw_os_error() == Some(libc::ESRCH) {
            let _ = child.wait();
            return ExitCode::SUCCESS;
        }
        kill_and_reap(&mut child);
        return ExitCode::FAILURE;
    }
    if let Ok(Some(_)) = child.try_wait() {
        return ExitCode::SUCCESS;
    }

    let mut events = [zero_kevent(); 4];
    loop {
        // SAFETY: `kq_fd` is a valid kqueue descriptor and `events` is a valid mutable buffer.
        let n = unsafe {
            libc::kevent(
                kq_fd,
                ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as libc::c_int,
                ptr::null(),
            )
        };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            kill_and_reap(&mut child);
            return ExitCode::FAILURE;
        }
        for ev in &events[..(n as usize)] {
            let filter = ev.filter;
            let ident = ev.ident;
            let flags = ev.flags;
            let data = ev.data;
            if filter == libc::EVFILT_PROC && ident == child_ident {
                let _ = child.wait();
                return ExitCode::SUCCESS;
            }
            if (filter == libc::EVFILT_PROC && ident == parent_ident)
                || filter == libc::EVFILT_SIGNAL
                || (filter == libc::EVFILT_READ
                    && ident == stdin_ident
                    && ((flags & libc::EV_EOF) != 0 || drain_stdin_and_check_eof(data)))
            {
                kill_and_reap(&mut child);
                return ExitCode::SUCCESS;
            }
        }
    }
}
