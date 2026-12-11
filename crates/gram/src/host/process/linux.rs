use std::{
    ffi::OsString,
    io,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{self, Command, ExitCode},
    sync::{Mutex, mpsc},
    thread,
};

use rustix::process::{Signal, getpid, getppid, kill_process, set_parent_process_death_signal};
use tokio::sync::oneshot;

pub(super) struct Child {
    inner: process::Child,
}

impl Child {
    pub(super) fn has_exited(&mut self) -> bool {
        !matches!(self.inner.try_wait(), Ok(None))
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.inner.kill();
        let _ = self.inner.wait();
    }
}

struct SpawnRequest {
    command: Command,
    reply: oneshot::Sender<io::Result<Child>>,
}

// Linux sends the parent-death signal when the thread that called spawn exits.
// Keep that thread alive for the process lifetime, independent of Tokio workers.
static SPAWNER: Mutex<Option<mpsc::Sender<SpawnRequest>>> = Mutex::new(None);

fn end_with_parent(command: &mut Command) {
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

fn enqueue_spawn(command: Command) -> io::Result<oneshot::Receiver<io::Result<Child>>> {
    let mut spawner = SPAWNER.lock().unwrap();
    if spawner.is_none() {
        let (sender, receiver) = mpsc::channel::<SpawnRequest>();
        thread::Builder::new()
            .name("gram-child-spawn".into())
            .spawn(move || {
                for SpawnRequest { mut command, reply } in receiver {
                    if reply.is_closed() {
                        continue;
                    }
                    // If the request was canceled during spawn, sending fails
                    // and dropping the returned Child stops the process.
                    let result = command.spawn().map(|inner| Child { inner });
                    let _ = reply.send(result);
                }
            })?;
        *spawner = Some(sender);
    }
    let (reply, result) = oneshot::channel();
    spawner
        .as_ref()
        .unwrap()
        .send(SpawnRequest { command, reply })
        .map_err(|_| io::Error::other("child spawn thread exited"))?;
    Ok(result)
}

pub(super) async fn spawn_end_with_parent(
    mut command: Command,
    _supervisor: Option<PathBuf>,
) -> io::Result<Child> {
    end_with_parent(&mut command);
    enqueue_spawn(command)?.await.map_err(io::Error::other)?
}

pub(super) fn run_supervisor(_args: &[OsString]) -> ExitCode {
    ExitCode::FAILURE
}

pub(super) fn is_running(pid: u32) -> bool {
    std::path::Path::new("/proc").join(pid.to_string()).exists()
}
