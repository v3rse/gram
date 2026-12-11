//! The OS file events behind [`config::file_events`](crate::config::file_events).
//!
//! `watch_folder(folder, name, wakes)` makes `folder`, watches it, and sends a wake once the
//! watch holds and then after changes to `name` in it, once its writer has finished. It watches
//! again if the folder is deleted or moved away. It returns when the receiver is dropped and
//! the next event shows it.

use std::time::Duration;

#[cfg(target_os = "linux")]
mod inotify;
#[cfg(target_os = "linux")]
pub(crate) use self::inotify::watch_folder;

#[cfg(target_os = "macos")]
mod fsevents;
#[cfg(target_os = "macos")]
pub(crate) use fsevents::watch_folder;

/// How long to wait before trying again to watch a folder.
const RETRY: Duration = Duration::from_secs(2);
