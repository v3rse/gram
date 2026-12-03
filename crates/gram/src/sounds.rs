//! gram's sounds and how they reach the speakers.
//!
//! The core only names a [`Sound`]; this module plays it without ever making the core wait.
//! Each sound goes into a small queue and a player thread hands it to an [`Output`]. If the
//! queue is full (the output is stuck), new sounds are dropped. A sound is a cue, not a record.
//!
//! The sounds are original (see `scripts/make-sounds.py` and `NOTICE`), compiled into the
//! binary, and nothing is read from disk or the network to play them.

use std::{
    ffi::OsString,
    io::{self, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use gram_core::{
    Sound,
    logline::{DiagnosticLog, EventCode, Field, Kind, Level, Step},
};

/// The WAV file for a sound: 48 kHz, mono, 16 bit, under 300 ms.
pub fn wav(sound: Sound) -> &'static [u8] {
    match sound {
        Sound::Start => include_bytes!("../assets/sounds/start.wav"),
        Sound::Done => include_bytes!("../assets/sounds/done.wav"),
        Sound::Error => include_bytes!("../assets/sounds/error.wav"),
    }
}

/// Something that can play a WAV file. It may take as long as it needs: it runs on the player
/// thread, never on the core's loop.
pub trait Output: Send + 'static {
    fn play(&mut self, wav: &[u8]);
}

/// Sounds waiting to play. A sound is about a quarter second long, so eight is plenty.
const QUEUE: usize = 8;

/// Drops the sounds that are waiting to play. A sound that is already playing is a quarter
/// second from its end and is left alone.
#[derive(Clone, Default)]
pub struct Silencer(Arc<AtomicU64>);

impl Silencer {
    /// Every sound queued before this call is skipped. Sounds queued after it play.
    pub fn silence(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Starts the player thread and returns the sink to give to `Core::set_sound_sink`, and the
/// [`Silencer`] to give to `Core::set_sound_silencer`. The sink never blocks and never fails.
/// The thread stops when the sink is dropped.
pub fn player(mut output: impl Output) -> (impl FnMut(Sound) + Send + 'static, Silencer) {
    let silencer = Silencer::default();
    let (queue, sounds) = mpsc::sync_channel::<(u64, Sound)>(QUEUE);
    let current = silencer.0.clone();
    let started = thread::Builder::new()
        .name("sounds".into())
        .spawn(move || {
            while let Ok((generation, sound)) = sounds.recv() {
                // A sound queued before the last mute is stale, however long it waited.
                if generation == current.load(Ordering::SeqCst) {
                    output.play(wav(sound));
                }
            }
        })
        .is_ok();
    let current = silencer.0.clone();
    let sink = move |sound| {
        if started {
            // A full queue means the output is stuck; drop the sound rather than wait.
            let _ = queue.try_send((current.load(Ordering::SeqCst), sound));
        }
    };
    (sink, silencer)
}

/// Plays through PipeWire's `pw-play`, which reads the WAV file from its standard input.
/// If `pw-play` cannot start, gram records the first failure and stays silent.
pub struct PipeWire {
    program: OsString,
    args: Vec<OsString>,
    limit: Duration,
    warned: bool,
    log: DiagnosticLog,
}

const PLAYER: &str = "pw-play";
/// A sound that has not finished after this long is cut off (a stuck audio server).
const PLAY_LIMIT: Duration = Duration::from_secs(3);

impl Default for PipeWire {
    fn default() -> Self {
        Self::with_player(PLAYER, ["--media-role", "Notification", "-"], PLAY_LIMIT)
    }
}

impl PipeWire {
    /// Plays through another program that reads a WAV file on its standard input, and stops it
    /// after `limit`. For tests that must not reach the speakers.
    pub fn with_player<A: Into<OsString>>(
        program: impl Into<OsString>,
        args: impl IntoIterator<Item = A>,
        limit: Duration,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            limit,
            warned: false,
            log: DiagnosticLog::default(),
        }
    }

    pub fn with_log(mut self, log: DiagnosticLog) -> Self {
        self.log = log;
        self
    }

    /// Starts the player and a thread that feeds it the WAV. The feeding runs apart from the
    /// caller because a player that never reads would block the write for good.
    fn spawn(&self, wav: Vec<u8>) -> io::Result<(Child, Option<thread::JoinHandle<()>>)> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let feeder = child.stdin.take().and_then(|mut stdin| {
            thread::Builder::new()
                .name("sounds-feed".into())
                .spawn(move || {
                    // Dropping stdin afterwards ends the file. If the player is killed first,
                    // the write fails and the thread ends.
                    let _ = stdin.write_all(&wav);
                })
                .ok()
        });
        Ok((child, feeder))
    }
}

impl Output for PipeWire {
    fn play(&mut self, wav: &[u8]) {
        let (mut child, feeder) = match self.spawn(wav.to_vec()) {
            Ok(started) => started,
            Err(error) => {
                if !self.warned {
                    self.warned = true;
                    let kind = if error.kind() == io::ErrorKind::NotFound {
                        Kind::PlayerMissing
                    } else {
                        Kind::PlayerFailed
                    };
                    self.log.record(
                        Level::Warn,
                        EventCode::Error,
                        &[Field::step(Step::Sounds), Field::kind(kind)],
                    );
                }
                return;
            }
        };
        // The limit covers the whole playback, the feeding included.
        let deadline = Instant::now() + self.limit;
        while matches!(child.try_wait(), Ok(None)) {
            if Instant::now() >= deadline {
                let _ = child.kill();
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = child.wait();
        if let Some(feeder) = feeder {
            // The child is gone, so the pipe is closed and the feeder has ended or will at once.
            let _ = feeder.join();
        }
    }
}
