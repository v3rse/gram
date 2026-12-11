use std::{
    io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
};

use rustix::process::{Signal, getpid, getppid, kill_process, set_parent_process_death_signal};
use tempfile::TempDir;
use tokio::sync::oneshot;

use super::{LaunchSpec, Running};

/// `llama-server` as a child process. Dropping it stops the process and removes the socket.
struct Process {
    child: Child,
    socket: PathBuf,
    _folder: TempDir,
}

impl Running for Process {
    fn socket(&self) -> &Path {
        &self.socket
    }

    fn has_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct SpawnRequest {
    command: Command,
    socket: PathBuf,
    folder: TempDir,
    reply: oneshot::Sender<io::Result<Process>>,
}

// Linux sends the parent-death signal when the thread that called spawn exits.
// Keep that thread alive for the process lifetime, independent of Tokio workers.
static SPAWNER: Mutex<Option<mpsc::Sender<SpawnRequest>>> = Mutex::new(None);

fn spawn_server(
    command: Command,
    socket: PathBuf,
    folder: TempDir,
) -> io::Result<oneshot::Receiver<io::Result<Process>>> {
    let mut spawner = SPAWNER.lock().unwrap();
    if spawner.is_none() {
        let (sender, receiver) = mpsc::channel::<SpawnRequest>();
        thread::Builder::new()
            .name("gram-llama-spawn".into())
            .spawn(move || {
                for SpawnRequest {
                    mut command,
                    socket,
                    folder,
                    reply,
                } in receiver
                {
                    if reply.is_closed() {
                        continue;
                    }
                    // If the request was canceled during spawn, sending fails
                    // and dropping the returned Process stops the child.
                    let result = command.spawn().map(|child| Process {
                        child,
                        socket,
                        _folder: folder,
                    });
                    let _ = reply.send(result);
                }
            })?;
        *spawner = Some(sender);
    }
    let (reply, result) = oneshot::channel();
    spawner
        .as_ref()
        .unwrap()
        .send(SpawnRequest {
            command,
            socket,
            folder,
            reply,
        })
        .map_err(|_| io::Error::other("llama-server spawn thread exited"))?;
    Ok(result)
}

pub(super) async fn spawn_supervised(spec: LaunchSpec) -> io::Result<Box<dyn Running>> {
    let parent = getpid();
    let mut command = Command::new(&spec.binary);
    command
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: only calls async-signal-safe `prctl` / `getppid` / `kill` wrappers in pre_exec.
    unsafe {
        command.pre_exec(move || {
            set_parent_process_death_signal(Some(Signal::KILL)).map_err(io::Error::from)?;
            if getppid() != Some(parent) {
                let _ = kill_process(getpid(), Signal::KILL);
            }
            Ok(())
        });
    }
    let process = spawn_server(command, spec.socket, spec.folder)?
        .await
        .map_err(io::Error::other)??;
    Ok(Box::new(process))
}
