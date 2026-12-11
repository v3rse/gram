//! gram's keys as Settings shows them.

use gram_core::{Chord, Trigger, platform::PlatformResult};
use gram_shell::KeyInfo;

pub const FIX_COMMAND: &str = "fix";
pub const REVIEW_COMMAND: &str = "review";
pub const REWRITE_COMMAND: &str = "rewrite";

/// A key as the General page shows it: the bind the system reports, or that it could
/// not be asked, and the line that binds the configured shortcut.
pub fn info(trigger: Trigger, configured: &Chord, live: PlatformResult<Option<String>>) -> KeyInfo {
    KeyInfo {
        trigger,
        unreadable: live.is_err(),
        label: live.unwrap_or_default(),
        bind_line: crate::host::shortcuts::bind_line(trigger, configured),
    }
}
