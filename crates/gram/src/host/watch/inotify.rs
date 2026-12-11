//! Linux: inotify reports finished writes and renames, so half a file is never read.

use std::{ffi::OsStr, fs, io, path::Path};

use futures::channel::mpsc;
use inotify::{EventMask, Inotify, WatchMask};

use super::RETRY;

pub(crate) fn watch_folder(folder: &Path, name: Option<&OsStr>, wakes: &mpsc::UnboundedSender<()>) {
    let mask = WatchMask::CLOSE_WRITE
        | WatchMask::MOVED_TO
        | WatchMask::MOVED_FROM
        | WatchMask::DELETE
        | WatchMask::DELETE_SELF
        | WatchMask::MOVE_SELF;
    let mut buffer = [0u8; 4096];
    while !wakes.is_closed() {
        let session = (|| {
            // gram's own folder; it is made so the watch has something to hold.
            fs::create_dir_all(folder)?;
            let inotify = Inotify::init()?;
            inotify.watches().add(folder, mask)?;
            io::Result::Ok(inotify)
        })();
        let Ok(mut inotify) = session else {
            std::thread::sleep(RETRY);
            continue;
        };
        // The folder may have changed between the first wake and the watch.
        let _ = wakes.unbounded_send(());
        loop {
            let Ok(events) = inotify.read_events_blocking(&mut buffer) else {
                break;
            };
            let mut wake = false;
            let mut lost = false;
            for event in events {
                lost |= event
                    .mask
                    .intersects(EventMask::IGNORED | EventMask::DELETE_SELF | EventMask::MOVE_SELF);
                wake |= name.is_none_or(|name| event.name == Some(name));
            }
            if (wake || lost) && wakes.unbounded_send(()).is_err() {
                return;
            }
            if lost {
                break;
            }
        }
    }
}
