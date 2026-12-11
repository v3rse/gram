//! Where gram's sounds play on each desktop. The portable queue and the [`Output`] trait live
//! in [`crate::sounds`]; this module only picks the output.

use gram_core::logline::DiagnosticLog;

use crate::sounds::Output;
#[cfg(target_os = "linux")]
use crate::sounds::{PLAY_LIMIT, PipedPlayer};

/// PipeWire's `pw-play`, from the `pipewire-audio` package.
#[cfg(target_os = "linux")]
pub fn output(log: DiagnosticLog) -> impl Output {
    PipedPlayer::with_player("pw-play", ["--media-role", "Notification", "-"], PLAY_LIMIT)
        .with_log(log)
}

/// Native in-memory WAV playback through `AVAudioPlayer` (`AVFAudio`).
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub fn output(log: DiagnosticLog) -> impl Output {
    macos::MacPlayer::new(crate::sounds::PLAY_LIMIT).with_log(log)
}
