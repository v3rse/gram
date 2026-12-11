use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use gram::sounds::{self, Output};
use gram_core::Sound;

const ALL: [Sound; 3] = [Sound::Start, Sound::Done, Sound::Error];

/// A WAV file's format and samples, read by hand so the test needs no audio crate.
struct Wav {
    channels: u16,
    rate: u32,
    bits: u16,
    samples: Vec<i16>,
}

fn parse(bytes: &[u8]) -> Wav {
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let mut at = 12;
    let (mut format, mut data) = (None, None);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..at + 8 + size];
        match id {
            b"fmt " => format = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    let format = format.expect("fmt chunk");
    assert_eq!(u16::from_le_bytes([format[0], format[1]]), 1, "PCM");
    Wav {
        channels: u16::from_le_bytes([format[2], format[3]]),
        rate: u32::from_le_bytes(format[4..8].try_into().unwrap()),
        bits: u16::from_le_bytes([format[14], format[15]]),
        samples: data
            .expect("data chunk")
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect(),
    }
}

#[test]
fn each_sound_is_a_short_quiet_mono_wav_that_is_not_silent() {
    for sound in ALL {
        let wav = parse(sounds::wav(sound));
        assert_eq!((wav.channels, wav.bits), (1, 16), "{sound:?}");
        let seconds = wav.samples.len() as f64 / f64::from(wav.rate);
        assert!((0.05..=0.4).contains(&seconds), "{sound:?} is {seconds} s");
        let peak = wav.samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((3_000..=12_000).contains(&peak), "{sound:?} peak {peak}");
        // Fades out to silence, so playback never ends on a click.
        assert!(
            wav.samples.last().unwrap().unsigned_abs() < 200,
            "{sound:?}"
        );
    }
}

#[test]
fn the_three_sounds_are_different() {
    assert_ne!(sounds::wav(Sound::Start), sounds::wav(Sound::Done));
    assert_ne!(sounds::wav(Sound::Done), sounds::wav(Sound::Error));
    assert_ne!(sounds::wav(Sound::Start), sounds::wav(Sound::Error));
}

struct Recorder(mpsc::Sender<Vec<u8>>);

impl Output for Recorder {
    fn play(&mut self, wav: &[u8]) {
        self.0.send(wav.to_vec()).unwrap();
    }
}

#[test]
fn the_player_hands_each_sound_to_the_output_in_order() {
    let (heard, outputs) = mpsc::channel();
    let (mut sink, _silencer) = sounds::player(Recorder(heard));

    for sound in ALL {
        sink(sound);
    }

    for sound in ALL {
        let played = outputs.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(played, sounds::wav(sound));
    }
}

/// An output that never returns until released: a stuck audio server.
struct Stuck(Arc<Mutex<mpsc::Receiver<()>>>);

impl Output for Stuck {
    fn play(&mut self, _: &[u8]) {
        let _ = self.0.lock().unwrap().recv();
    }
}

#[test]
fn a_stuck_output_never_makes_the_sink_wait() {
    let (release, released) = mpsc::channel();
    let (mut sink, _silencer) = sounds::player(Stuck(Arc::new(Mutex::new(released))));

    let started = Instant::now();
    for _ in 0..1_000 {
        sink(Sound::Start);
    }

    // The 75 ms capsule budget is the core's; the sink must cost it nothing close to that.
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "{:?}",
        started.elapsed()
    );
    drop(release);
}

/// A stalled output that tells the test when each sound reaches it.
struct Gate {
    started: mpsc::Sender<Vec<u8>>,
    release: mpsc::Receiver<()>,
}

impl Output for Gate {
    fn play(&mut self, wav: &[u8]) {
        self.started.send(wav.to_vec()).unwrap();
        let _ = self.release.recv();
    }
}

#[test]
fn muting_drops_the_sounds_that_are_still_queued() {
    let (started, starts) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (mut sink, silencer) = sounds::player(Gate {
        started,
        release: released,
    });

    // The first sound stalls in the output; the other seven wait behind it.
    sink(Sound::Start);
    starts.recv_timeout(Duration::from_secs(5)).unwrap();
    for _ in 0..7 {
        sink(Sound::Done);
    }
    silencer.silence();
    for _ in 0..7 {
        release.send(()).unwrap();
    }

    // Nothing queued before the mute starts once the output is free again.
    assert!(starts.recv_timeout(Duration::from_millis(300)).is_err());

    // Sounds after an unmute still play.
    sink(Sound::Error);
    assert_eq!(
        starts.recv_timeout(Duration::from_secs(5)).unwrap(),
        sounds::wav(Sound::Error)
    );
    drop(release);
}

/// A player that does not read its input, and records its process id so the test can see it end.
#[cfg(target_os = "linux")]
fn silent_player(name: &str, limit: Duration) -> (sounds::PipedPlayer, std::path::PathBuf) {
    let pid_file = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_file(&pid_file);
    let output = sounds::PipedPlayer::with_player(
        "sh",
        [
            "-c".into(),
            format!("echo $$ > '{}'; exec sleep 30", pid_file.display()),
        ],
        limit,
    );
    (output, pid_file)
}

#[cfg(target_os = "linux")]
#[test]
fn a_player_that_never_reads_its_input_is_cut_off_and_reaped() {
    let (mut output, pid_file) = silent_player("silent-player.pid", Duration::from_millis(300));
    // Larger than any pipe buffer, so the write would wait on the player forever.
    let wav = vec![0u8; 4 << 20];

    let started = Instant::now();
    output.play(&wav);

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    assert!(
        !std::path::Path::new("/proc").join(pid.trim()).exists(),
        "player {pid} is still there or was not reaped"
    );
}

#[test]
fn a_missing_player_is_not_an_error() {
    let mut output =
        sounds::PipedPlayer::with_player("gram-no-such-player", ["-"], Duration::from_secs(1));
    output.play(sounds::wav(Sound::Start));
}

/// Plays each sound once through the real output. Manual check, so it is ignored by default:
/// `cargo test -p gram --test sounds -- --ignored`. It is audible, so do not loop it.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "plays through the speakers"]
fn plays_through_pipewire() {
    let mut output = gram::host::sounds::output(gram_core::logline::DiagnosticLog::default());
    for sound in ALL {
        output.play(sounds::wav(sound));
    }
}

/// Plays each sound once through `AVAudioPlayer`. Manual check on macOS, ignored by default:
/// `cargo test -p gram --test sounds -- --ignored`. It is audible, so do not loop it.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "plays through the speakers"]
fn plays_through_coreaudio() {
    let mut output = gram::host::sounds::output(gram_core::logline::DiagnosticLog::default());
    for sound in ALL {
        output.play(sounds::wav(sound));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_output_handles_playback_without_hanging() {
    let mut output = gram::host::sounds::output(gram_core::logline::DiagnosticLog::default());
    let started = Instant::now();
    output.play(sounds::wav(Sound::Start));
    assert!(
        started.elapsed() <= sounds::PLAY_LIMIT + Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
}
