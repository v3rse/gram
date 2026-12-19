use crate::SurfaceState;

/// A sound gram plays at a moment of a flow. The core names the sound; the daemon plays it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// A Fix began and its busy orb opened.
    Start,
    /// Corrections were applied, or a Rewrite was accepted.
    Done,
    /// A Fix, Review or Rewrite failed.
    Error,
}

impl Sound {
    /// The sound that goes with a surface when it appears. Notices stay silent: they are
    /// information, not a failure. `Start` goes with the busy orb of a new Fix, which
    /// the state alone cannot tell from a dismissal, so the core plays it at that moment.
    pub fn for_state(state: &SurfaceState) -> Option<Sound> {
        match state {
            SurfaceState::Applied { .. } | SurfaceState::Rewritten { .. } => Some(Sound::Done),
            SurfaceState::Error { .. } => Some(Sound::Error),
            _ => None,
        }
    }
}

/// Where the core sends sounds. The sink must return at once: it runs on the core's loop, so
/// a sink that waits would delay the surfaces. The daemon's hands each sound to a player thread.
#[derive(Default)]
pub(crate) struct Sounds {
    sink: Option<Box<dyn FnMut(Sound) + Send>>,
    silencer: Option<Box<dyn FnMut() + Send>>,
    muted: bool,
}

impl Sounds {
    pub(crate) fn set_sink(&mut self, sink: impl FnMut(Sound) + Send + 'static) {
        self.sink = Some(Box::new(sink));
    }

    pub(crate) fn set_silencer(&mut self, silencer: impl FnMut() + Send + 'static) {
        self.silencer = Some(Box::new(silencer));
    }

    /// Turning sounds off also tells the silencer, so sounds already handed to the sink stop.
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        let was_muted = std::mem::replace(&mut self.muted, !enabled);
        if !enabled
            && !was_muted
            && let Some(silencer) = &mut self.silencer
        {
            silencer();
        }
    }

    pub(crate) fn play(&mut self, sound: Sound) {
        if !self.muted
            && let Some(sink) = &mut self.sink
        {
            sink(sound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CardSlot, SurfacePlacement, platform::ScreenRect};

    #[test]
    fn an_accepted_rewrite_sounds_like_done_and_idle_is_silent() {
        let rect = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let placement = SurfacePlacement {
            work_area: rect,
            inline_applied: false,
            orb: None,
            capsule: rect,
            card_slot: CardSlot {
                right: 100.0,
                left: 0.0,
                above: false,
                from_y: 0.0,
                limit_y: 100.0,
            },
        };
        let rewritten = SurfaceState::Rewritten {
            shown_at: std::time::Instant::now(),
            placement,
            undo_key: Some("Ctrl+Z".into()),
        };
        assert_eq!(Sound::for_state(&rewritten), Some(Sound::Done));
        assert_eq!(Sound::for_state(&SurfaceState::Idle), None);
    }
}
