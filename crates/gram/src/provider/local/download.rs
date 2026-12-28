//! Daemon-owned persistent download manager for local model assets (GRAM-67).
//!
//! Keeps one background download running across text-field focus changes and Settings window
//! open/close cycles. Dropping a subscriber stream only detaches that viewer; explicit
//! cancellation (`cancel`) aborts the background task and removes temporary files.

use std::sync::{Arc, Mutex};

use futures::{StreamExt, stream};
use gram_core::{DownloadError, DownloadProgress, DownloadStream};
use tokio::{sync::watch, task::JoinHandle};

use super::assets::LocalAssets;

/// Current state of the background local model download.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadSnapshot {
    #[default]
    Idle,
    Running(DownloadProgress),
    Done,
    Failed(DownloadError),
}

#[derive(Clone)]
pub(crate) struct DownloadHub {
    inner: Arc<Inner>,
}

struct TaskState {
    generation: u64,
    handle: Option<JoinHandle<()>>,
}

struct Inner {
    tx: watch::Sender<DownloadSnapshot>,
    task: Mutex<TaskState>,
}

/// Bind publication and subscribers to one task. Aborting a Tokio task alone cannot
/// interrupt synchronous code between the last network read and the final rename.
#[derive(Default)]
pub(super) struct Transfer(Option<(Arc<Inner>, u64)>);

impl Transfer {
    pub(super) fn publish(
        &self,
        install: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<(), DownloadError> {
        let _guard = if let Some((inner, generation)) = &self.0 {
            let state = inner.task.lock().unwrap();
            if state.generation != *generation {
                return Err(DownloadError::Cancelled);
            }
            Some(state)
        } else {
            None
        };
        install().map_err(|_| DownloadError::Failed)
    }
}

impl Default for DownloadHub {
    fn default() -> Self {
        let (tx, _) = watch::channel(DownloadSnapshot::Idle);
        Self {
            inner: Arc::new(Inner {
                tx,
                task: Mutex::new(TaskState {
                    generation: 0,
                    handle: None,
                }),
            }),
        }
    }
}

impl DownloadHub {
    pub(crate) fn snapshot(&self) -> DownloadSnapshot {
        *self.inner.tx.borrow()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<DownloadSnapshot> {
        self.inner.tx.subscribe()
    }

    pub(crate) fn progress(&self) -> Option<DownloadProgress> {
        match *self.inner.tx.borrow() {
            DownloadSnapshot::Running(progress) => Some(progress),
            _ => None,
        }
    }

    /// Wake Settings to recheck the files after startup discards a damaged file.
    pub(super) fn files_changed(&self) {
        self.inner.tx.send_if_modified(|snapshot| {
            if matches!(snapshot, DownloadSnapshot::Running(_)) {
                return false;
            }
            *snapshot = DownloadSnapshot::Idle;
            true
        });
    }

    /// Start downloading missing local assets if no download is currently running, and return
    /// a receiver observing progress and completion.
    pub(crate) fn ensure_started(
        &self,
        assets: &LocalAssets,
    ) -> (watch::Receiver<DownloadSnapshot>, u64) {
        let mut state = self.inner.task.lock().unwrap();
        if assets.installed() {
            state.handle.take();
            self.inner.tx.send_replace(DownloadSnapshot::Done);
            return (self.inner.tx.subscribe(), state.generation);
        }
        if assets.pin_error().is_some() {
            state.handle.take();
            state.generation = state.generation.wrapping_add(1);
            self.inner
                .tx
                .send_replace(DownloadSnapshot::Failed(DownloadError::Failed));
            return (self.inner.tx.subscribe(), state.generation);
        }
        if state
            .handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return (self.inner.tx.subscribe(), state.generation);
        }
        state.generation = state.generation.wrapping_add(1);
        let my_gen = state.generation;
        let total = assets.offer().map_or(0, |offer| offer.bytes);
        self.inner
            .tx
            .send_replace(DownloadSnapshot::Running(DownloadProgress {
                done: 0,
                total,
            }));
        let rx = self.inner.tx.subscribe();
        let inner = Arc::clone(&self.inner);
        let assets = assets.clone();
        let handle = tokio::spawn(async move {
            struct Guard {
                inner: Arc<Inner>,
                generation: u64,
                finished: bool,
            }
            impl Drop for Guard {
                fn drop(&mut self) {
                    if self.finished {
                        return;
                    }
                    let state = self.inner.task.lock().unwrap();
                    if state.generation == self.generation
                        && matches!(*self.inner.tx.borrow(), DownloadSnapshot::Running(_))
                    {
                        let next = if std::thread::panicking() {
                            DownloadSnapshot::Failed(DownloadError::Failed)
                        } else {
                            DownloadSnapshot::Idle
                        };
                        self.inner.tx.send_replace(next);
                    }
                }
            }
            let mut guard = Guard {
                inner: Arc::clone(&inner),
                generation: my_gen,
                finished: false,
            };
            let mut stream = assets.download_for(Transfer(Some((inner.clone(), my_gen))));
            while let Some(item) = stream.next().await {
                let state = inner.task.lock().unwrap();
                if state.generation != my_gen {
                    guard.finished = true;
                    return;
                }
                match item {
                    Ok(progress) => {
                        inner.tx.send_replace(DownloadSnapshot::Running(progress));
                    }
                    Err(error) => {
                        guard.finished = true;
                        inner.tx.send_replace(DownloadSnapshot::Failed(error));
                        return;
                    }
                }
            }
            let state = inner.task.lock().unwrap();
            if state.generation == my_gen {
                guard.finished = true;
                inner.tx.send_replace(DownloadSnapshot::Done);
            }
        });
        state.handle = Some(handle);
        (rx, my_gen)
    }

    /// Explicitly cancel any in-flight background download (aborts the task and drops
    /// `LocalAssets::download`, which removes its temporary files).
    pub(crate) fn cancel(&self) {
        let mut state = self.inner.task.lock().unwrap();
        state.generation = state.generation.wrapping_add(1);
        if let Some(handle) = state.handle.take() {
            handle.abort();
        }
        if !matches!(*self.inner.tx.borrow(), DownloadSnapshot::Idle) {
            self.inner.tx.send_replace(DownloadSnapshot::Idle);
        }
    }

    /// Attach a [`DownloadStream`] to the background download, starting it if needed.
    /// Dropping the returned stream only detaches this subscriber; the background task
    /// continues until completion or explicit [`cancel`].
    pub(crate) fn stream(&self, assets: &LocalAssets) -> DownloadStream<'static> {
        let (mut rx, generation) = self.ensure_started(assets);
        let inner = self.inner.clone();
        let initial = *rx.borrow_and_update();
        let state = (rx, Some(initial), false, inner);
        stream::unfold(state, move |(mut rx, pending, done, inner)| async move {
            if done {
                return None;
            }
            let snapshot = match pending {
                Some(snap) => snap,
                None => {
                    if rx.changed().await.is_err() {
                        return None;
                    }
                    *rx.borrow_and_update()
                }
            };
            // A watch receiver can skip Idle if the next tier starts immediately.
            if inner.task.lock().unwrap().generation != generation {
                return Some((Err(DownloadError::Cancelled), (rx, None, true, inner)));
            }
            match snapshot {
                DownloadSnapshot::Running(progress) => {
                    Some((Ok(progress), (rx, None, false, inner)))
                }
                DownloadSnapshot::Done => None,
                DownloadSnapshot::Failed(error) => Some((Err(error), (rx, None, true, inner))),
                // Cancelled explicitly (e.g. from Settings) while this subscriber was attached:
                // report `Cancelled` so `Core` closes the toast quietly without an error banner.
                DownloadSnapshot::Idle => {
                    Some((Err(DownloadError::Cancelled), (rx, None, true, inner)))
                }
            }
        })
        .boxed()
    }
}
