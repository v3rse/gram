//! A single Undo can be delivered before the deadline, while the edited field still has focus.

#[cfg(target_os = "macos")]
pub(crate) mod native;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::channel::oneshot;
use gram_core::CaughtKey;

// CGEvent's device-independent modifier bits. Caps Lock and device bits do not
// change the shortcut. Shift+Cmd+Z goes to the app as Redo.
const COMMAND: u64 = 1 << 20;
const MODIFIER_MASK: u64 = COMMAND | (1 << 17) | (1 << 18) | (1 << 19) | (1 << 23);
const MAX_DECISION_TIME: Duration = Duration::from_millis(40);

fn is_undo_chord(flags: u64, repeat: bool, is_z: impl FnOnce() -> bool) -> bool {
    flags & MODIFIER_MASK == COMMAND && !repeat && is_z()
}

/// The native focus check reads metadata only. Tests supply a clock and focus without
/// installing a tap or asking for desktop permissions.
trait Context {
    fn now(&self) -> Instant;
    fn still_focused(&self) -> bool;
}

struct Lease {
    deadline: Instant,
    state: Mutex<State>,
}

struct State {
    undo: Option<oneshot::Sender<CaughtKey>>,
    remove_tap: Option<Box<dyn FnOnce() + Send>>,
}

struct Guard(Arc<Lease>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Lease {
    fn new(deadline: Instant) -> (Self, oneshot::Receiver<CaughtKey>) {
        let (undo, receiver) = oneshot::channel();
        let lease = Self {
            deadline,
            state: Mutex::new(State {
                undo: Some(undo),
                remove_tap: None,
            }),
        };
        (lease, receiver)
    }

    fn set_removal(&self, remove_tap: impl FnOnce() + Send + 'static) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.undo.is_some() {
            state.remove_tap = Some(Box::new(remove_tap));
            return true;
        }
        drop(state);
        remove_tap();
        false
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        // After delivery, let the native loop process the callback's return before
        // it removes the port. The stream can drop as soon as its Undo arrives.
        if let Some(undo) = state.undo.take() {
            let remove_tap = state.remove_tap.take();
            drop(state);
            if let Some(remove_tap) = remove_tap {
                remove_tap();
            }
            drop(undo);
        }
    }

    fn finish(&self) {
        self.close();
        let remove_tap = self.state.lock().unwrap().remove_tap.take();
        if let Some(remove_tap) = remove_tap {
            remove_tap();
        }
    }

    fn before_deadline(&self, context: &impl Context) -> bool {
        let active = self.state.lock().unwrap().undo.is_some();
        if active && context.now() < self.deadline {
            return true;
        }
        self.close();
        false
    }

    fn check_focus(&self, context: &impl Context) -> bool {
        if self.before_deadline(context) && context.still_focused() {
            // Accessibility can take time. Close if another thread dropped the stream
            // or if the deadline passed during that call.
            return self.before_deadline(context);
        }
        self.close();
        false
    }

    /// True only when the caller can suppress this event and an Undo was delivered.
    fn event(&self, context: &impl Context, is_undo: impl FnOnce() -> bool) -> bool {
        let started = context.now();
        if !self.before_deadline(context) || !is_undo() || !self.check_focus(context) {
            return false;
        }
        let mut state = self.state.lock().unwrap();
        let now = context.now();
        if now >= self.deadline || now.duration_since(started) >= MAX_DECISION_TIME {
            drop(state);
            self.close();
            return false;
        }
        let undo = state.undo.take();
        undo.is_some_and(|undo| undo.send(CaughtKey::Undo).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    use super::*;

    struct Fake {
        now: Cell<Instant>,
        focused: Cell<bool>,
        focus_delay: Cell<Duration>,
    }

    impl Context for Fake {
        fn now(&self) -> Instant {
            self.now.get()
        }

        fn still_focused(&self) -> bool {
            self.now.set(self.now.get() + self.focus_delay.get());
            self.focused.get()
        }
    }

    fn fixture() -> (
        Fake,
        Arc<Lease>,
        oneshot::Receiver<CaughtKey>,
        Arc<AtomicBool>,
    ) {
        let now = Instant::now();
        let fake = Fake {
            now: Cell::new(now),
            focused: Cell::new(true),
            focus_delay: Cell::default(),
        };
        let (lease, undo) = Lease::new(now + Duration::from_secs(4));
        let removed = Arc::new(AtomicBool::new(false));
        let stop = removed.clone();
        assert!(lease.set_removal(move || stop.store(true, Ordering::Relaxed)));
        (fake, Arc::new(lease), undo, removed)
    }

    #[test]
    fn only_undo_is_suppressed_and_only_once() {
        let (fake, lease, mut undo, removed) = fixture();
        assert!(!lease.event(&fake, || false));
        assert_eq!(undo.try_recv(), Ok(None));
        assert!(!removed.load(Ordering::Relaxed));
        assert!(lease.event(&fake, || true));
        lease.finish();
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Ok(Some(CaughtKey::Undo)));
        assert!(!lease.event(&fake, || true));
    }

    #[test]
    fn only_a_fresh_command_z_matches() {
        assert!(is_undo_chord(COMMAND, false, || true));
        assert!(is_undo_chord(COMMAND | (1 << 16), false, || true));
        assert!(!is_undo_chord(COMMAND, false, || false));
        assert!(!is_undo_chord(COMMAND, true, || panic!("repeat")));
        assert!(!is_undo_chord(0, false, || panic!("plain typing")));
        for extra in [17, 18, 19, 23] {
            assert!(!is_undo_chord(COMMAND | (1 << extra), false, || panic!(
                "modified"
            )));
        }
    }

    #[test]
    fn deadline_is_exclusive_even_when_it_passes_during_focus_check() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.focus_delay.set(Duration::from_secs(4));
        assert!(!lease.event(&fake, || true));
        assert!(removed.load(Ordering::Relaxed));
        assert!(undo.try_recv().is_err());
    }

    #[test]
    fn a_slow_focus_check_leaves_undo_to_the_app() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.focus_delay.set(MAX_DECISION_TIME);
        assert!(!lease.event(&fake, || true));
        assert!(removed.load(Ordering::Relaxed));
        assert!(undo.try_recv().is_err());
    }

    #[test]
    fn deadline_removes_tap_even_without_a_key() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.now.set(lease.deadline);
        assert!(!lease.before_deadline(&fake));
        assert!(removed.load(Ordering::Relaxed));
        assert!(undo.try_recv().is_err());
    }

    #[test]
    fn focus_loss_removes_tap_even_without_a_key() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.focused.set(false);
        assert!(!lease.check_focus(&fake));
        fake.focused.set(true);
        assert!(!lease.event(&fake, || true));
        assert!(removed.load(Ordering::Relaxed));
        assert!(undo.try_recv().is_err());
    }

    #[test]
    fn closed_lease_rejects_late_installation() {
        let (_, lease, mut undo, removed) = fixture();
        drop(Guard(lease.clone()));
        assert!(removed.load(Ordering::Relaxed));
        assert!(undo.try_recv().is_err());
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        assert!(!lease.set_removal(move || flag.store(true, Ordering::Relaxed)));
        assert!(stopped.load(Ordering::Relaxed));
    }

    #[test]
    fn undo_passes_through_if_consumer_is_gone() {
        let (fake, lease, undo, removed) = fixture();
        drop(undo);
        assert!(!lease.event(&fake, || true));
        lease.finish();
        assert!(removed.load(Ordering::Relaxed));
    }
}
