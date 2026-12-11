//! Native macOS WAV playback from memory via `AVAudioPlayer` (`AVFAudio`).
//!
//! Each sound plays on the dedicated sound worker thread from [`crate::sounds::player`].
//! Failures (such as invalid audio data or a headless runner with no output device) log a
//! single warning and stay silent without delaying the core.

use std::{
    thread,
    time::{Duration, Instant},
};

use gram_core::logline::{DiagnosticLog, EventCode, Field, Kind, Level, Step};
use objc2::{AnyThread as _, rc::autoreleasepool};
use objc2_avf_audio::AVAudioPlayer;
use objc2_foundation::NSData;

use crate::sounds::Output;

/// Plays in-memory WAV audio through `AVAudioPlayer`, capped at `limit`.
pub struct MacPlayer {
    limit: Duration,
    warned: bool,
    log: DiagnosticLog,
}

/// Decoded audio metadata from `AVAudioPlayer::initWithData:error:`.
#[cfg(test)]
pub(crate) struct PlayerInfo {
    pub(crate) duration_secs: f64,
    pub(crate) channels: usize,
}

impl MacPlayer {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            warned: false,
            log: DiagnosticLog::default(),
        }
    }

    pub fn with_log(mut self, log: DiagnosticLog) -> Self {
        self.log = log;
        self
    }

    fn record_failure(&mut self) {
        if !self.warned {
            self.warned = true;
            self.log.record(
                Level::Warn,
                EventCode::Error,
                &[Field::step(Step::Sounds), Field::kind(Kind::PlayerFailed)],
            );
        }
    }

    fn try_play(&self, wav: &[u8]) -> bool {
        if wav.is_empty() {
            return false;
        }
        autoreleasepool(|_| {
            let data = NSData::with_bytes(wav);
            // SAFETY: `AVAudioPlayer` is allocated on the sound worker thread and initialized
            // synchronously with an immutable `NSData` buffer; the retained player stays on
            // this thread until playback completes or `self.limit` expires.
            let player = unsafe {
                let Ok(player) = AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data)
                else {
                    return false;
                };
                if !player.prepareToPlay() || !player.play() {
                    return false;
                }
                player
            };
            let deadline = Instant::now() + self.limit;
            // SAFETY: `player` is valid and owned on this thread for the duration of the loop.
            while unsafe { player.isPlaying() } {
                if Instant::now() >= deadline {
                    unsafe { player.stop() };
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            true
        })
    }
}

impl Output for MacPlayer {
    fn play(&mut self, wav: &[u8]) {
        if !self.try_play(wav) {
            self.record_failure();
        }
    }
}

#[cfg(test)]
pub(crate) fn inspect_wav_player(wav: &[u8]) -> Result<PlayerInfo, String> {
    if wav.is_empty() {
        return Err("empty WAV buffer".into());
    }
    autoreleasepool(|_| {
        let data = NSData::with_bytes(wav);
        // SAFETY: `AVAudioPlayer::initWithData:error:` decodes the in-memory WAV bytes and
        // returns either a retained player or an `NSError`.
        let player = unsafe { AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data) }
            .map_err(|error| format!("AVAudioPlayer init error code {}", error.code()))?;
        // SAFETY: `player` is freshly initialized and stays local to this scope.
        let (duration_secs, channels) = unsafe { (player.duration(), player.numberOfChannels()) };
        Ok(PlayerInfo {
            duration_secs,
            channels,
        })
    })
}

#[cfg(test)]
mod tests {
    use gram_core::Sound;

    use super::*;
    use crate::sounds;

    #[test]
    fn invalid_wav_fails_gracefully_and_logs_once() {
        let log = DiagnosticLog::default();
        let mut player = MacPlayer::new(Duration::from_millis(200)).with_log(log);
        player.play(b"not a wav");
        player.play(&[]);
        assert!(player.warned);
    }

    #[test]
    fn embedded_wavs_initialize_avaudioplayer_or_skip_without_audio_hardware() {
        for sound in [Sound::Start, Sound::Done, Sound::Error] {
            let wav = sounds::wav(sound);
            match inspect_wav_player(wav) {
                Ok(info) => {
                    assert_eq!(info.channels, 1, "{sound:?}");
                    assert!(
                        (0.05..=0.4).contains(&info.duration_secs),
                        "{sound:?} duration {}",
                        info.duration_secs
                    );
                }
                Err(reason) => {
                    eprintln!(
                        "skipping AVAudioPlayer initialization check for {sound:?}: {reason}"
                    );
                    return;
                }
            }
        }
    }
}
