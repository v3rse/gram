//! macOS: FSEvents, through the `notify` crate.
//!
//! FSEvents does not say when a writer closes a file, so a wake waits for the folder to be
//! quiet for a moment. A writer that pauses for longer can be read half way; its next write
//! wakes the reader again.

use std::{
    ffi::OsStr,
    fs,
    path::Path,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use futures::channel::mpsc;
use notify::{Event, RecursiveMode, Watcher};

use super::RETRY;

/// The folder is quiet when no event arrives for this long.
const QUIET: Duration = Duration::from_millis(100);
/// A folder that never goes quiet is read after this long anyway.
const LONGEST_WAIT: Duration = Duration::from_secs(1);

pub(crate) fn watch_folder(folder: &Path, name: Option<&OsStr>, wakes: &mpsc::UnboundedSender<()>) {
    let trace_fixture = folder.file_name().is_some_and(|name| {
        name.to_str()
            .is_some_and(|name| name.starts_with("watch-replace"))
    });
    while !wakes.is_closed() {
        let (sender, events) = channel();
        let session = (|| -> notify::Result<_> {
            // gram's own folder; it is made so the watch has something to hold.
            fs::create_dir_all(folder)?;
            let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
                if trace_fixture {
                    match &event {
                        Ok(event) => eprintln!(
                            "replacement fixture event: {:?} {:?} {:?}",
                            event.kind,
                            event.info(),
                            event
                                .paths
                                .iter()
                                .map(|path| path.file_name())
                                .collect::<Vec<_>>(),
                        ),
                        Err(error) => {
                            eprintln!("replacement fixture event error: {:?}", error.kind)
                        }
                    }
                }
                let _ = sender.send(event);
            })?;
            watcher.watch(folder, RecursiveMode::NonRecursive)?;
            Ok(watcher)
        })();
        let Ok(_watcher) = session else {
            std::thread::sleep(RETRY);
            continue;
        };
        // The folder may have changed between the first wake and the watch.
        if trace_fixture {
            eprintln!("replacement fixture watch installed");
        }
        let _ = wakes.unbounded_send(());
        while let Some((changed, failed)) = next_burst(&events, name) {
            // FSEvents follows a path, not a folder, so look whether it is still there.
            let lost = failed || !folder.is_dir();
            if trace_fixture {
                eprintln!("replacement fixture burst: changed={changed} lost={lost}");
            }
            if (changed || lost) && wakes.unbounded_send(()).is_err() {
                return;
            }
            if lost {
                break;
            }
        }
    }
}

/// Waits for events and reads them until the folder is quiet. Says whether `name` may have
/// changed and whether the watch failed, or `None` when no more events can come.
fn next_burst(
    events: &Receiver<notify::Result<Event>>,
    name: Option<&OsStr>,
) -> Option<(bool, bool)> {
    let mut next = events.recv().ok();
    next.as_ref()?;
    let deadline = Instant::now() + LONGEST_WAIT;
    let (mut changed, mut failed) = (false, false);
    while let Some(event) = next {
        match event {
            // A rescan means events were dropped, so anything may have changed.
            Ok(event) => {
                changed |= event.need_rescan()
                    || name.is_none_or(|name| {
                        event
                            .paths
                            .iter()
                            .any(|path| path.file_name() == Some(name))
                    });
            }
            Err(_) => failed = true,
        }
        let left = deadline.saturating_duration_since(Instant::now());
        next = if left.is_zero() {
            None
        } else {
            events.recv_timeout(QUIET.min(left)).ok()
        };
    }
    Some((changed, failed))
}
