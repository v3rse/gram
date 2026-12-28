//! Capture requested card keys or one Undo while the original field still has focus.

#[cfg(target_os = "macos")]
pub(crate) mod native;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::channel::mpsc;
use gram_core::CaughtKey;

// CGEvent's device-independent modifier bits. Caps Lock and device bits do not
// change the shortcut. Shift+Cmd+Z goes to the app as Redo.
const SHIFT: u64 = 1 << 17;
const COMMAND: u64 = 1 << 20;
const MODIFIER_MASK: u64 = COMMAND | SHIFT | (1 << 18) | (1 << 19) | (1 << 22) | (1 << 23);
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
    keys: Vec<CaughtKey>,
    state: Mutex<State>,
}

struct State {
    sender: Option<mpsc::Sender<CaughtKey>>,
    delivering: bool,
    remove_tap: Option<Box<dyn FnOnce() + Send>>,
}

struct Guard(Arc<Lease>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Lease {
    fn new(deadline: Instant, keys: &[CaughtKey]) -> (Self, mpsc::Receiver<CaughtKey>) {
        // One sender reserves one slot. Never block the tap or queue a burst of answers.
        let (sender, receiver) = mpsc::channel(0);
        let lease = Self {
            deadline,
            keys: keys.to_vec(),
            state: Mutex::new(State {
                sender: Some(sender),
                delivering: false,
                remove_tap: None,
            }),
        };
        (lease, receiver)
    }

    fn set_removal(&self, remove_tap: impl FnOnce() + Send + 'static) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.sender.is_some() {
            state.remove_tap = Some(Box::new(remove_tap));
            return true;
        }
        drop(state);
        remove_tap();
        false
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        let sender = state.sender.take();
        // Core can drop its stream as soon as the send wakes it. In that case the
        // worker removes the port after Core Graphics processes the callback return.
        let remove_tap = if state.delivering {
            None
        } else {
            state.remove_tap.take()
        };
        drop(state);
        if let Some(remove_tap) = remove_tap {
            remove_tap();
        }
        drop(sender);
    }

    fn returned(&self) {
        self.state.lock().unwrap().delivering = false;
    }

    fn finish(&self) {
        self.returned();
        self.close();
    }

    fn before_deadline(&self, context: &impl Context) -> bool {
        let active = self.state.lock().unwrap().sender.is_some();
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

    fn requested_key(
        &self,
        code: i64,
        flags: u64,
        repeat: bool,
        is_z: impl FnOnce() -> bool,
    ) -> Option<CaughtKey> {
        // Core also requests Escape after Fix/Review. On macOS that lease
        // has always left Escape with the editor.
        if self.keys.contains(&CaughtKey::Undo) {
            return is_undo_chord(flags, repeat, is_z).then_some(CaughtKey::Undo);
        }
        if repeat {
            return None;
        }
        // Layout-independent Carbon virtual keys. Both Return and keypad Enter work.
        let key = match (code, flags & MODIFIER_MASK) {
            (0x24 | 0x4c, 0) => CaughtKey::Enter,
            (0x24 | 0x4c, SHIFT) => CaughtKey::ShiftEnter,
            (0x30, 0) => CaughtKey::Tab,
            (0x35, 0) => CaughtKey::Escape,
            _ => return None,
        };
        self.keys.contains(&key).then_some(key)
    }

    /// Suppress only after delivering the action to the still-open stream.
    fn event(
        &self,
        context: &impl Context,
        code: i64,
        flags: u64,
        repeat: bool,
        is_z: impl FnOnce() -> bool,
    ) -> bool {
        let started = context.now();
        if !self.before_deadline(context) {
            return false;
        }
        let Some(key) = self.requested_key(code, flags, repeat, is_z) else {
            return false;
        };
        if !self.check_focus(context) {
            return false;
        }
        let mut state = self.state.lock().unwrap();
        let now = context.now();
        if now >= self.deadline || now.duration_since(started) >= MAX_DECISION_TIME {
            drop(state);
            self.close();
            return false;
        }
        let Some(sender) = &mut state.sender else {
            return false;
        };
        if sender.try_send(key).is_err() {
            return false;
        }
        state.delivering = true;
        if key == CaughtKey::Undo {
            state.sender = None;
        }
        true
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

    fn fixture() -> (Fake, Arc<Lease>, mpsc::Receiver<CaughtKey>, Arc<AtomicBool>) {
        fixture_for(&[CaughtKey::Undo])
    }

    fn fixture_for(
        keys: &[CaughtKey],
    ) -> (Fake, Arc<Lease>, mpsc::Receiver<CaughtKey>, Arc<AtomicBool>) {
        let now = Instant::now();
        let fake = Fake {
            now: Cell::new(now),
            focused: Cell::new(true),
            focus_delay: Cell::default(),
        };
        let (lease, undo) = Lease::new(now + Duration::from_secs(4), keys);
        let removed = Arc::new(AtomicBool::new(false));
        let stop = removed.clone();
        assert!(lease.set_removal(move || stop.store(true, Ordering::Relaxed)));
        (fake, Arc::new(lease), undo, removed)
    }

    #[test]
    fn only_undo_is_suppressed_and_only_once() {
        let (fake, lease, mut undo, removed) = fixture();
        assert!(!lease.event(&fake, 6, COMMAND, false, || false));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert!(!removed.load(Ordering::Relaxed));
        assert!(lease.event(&fake, 6, COMMAND, false, || true));
        lease.finish();
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Ok(CaughtKey::Undo));
        assert!(!lease.event(&fake, 6, COMMAND, false, || true));
    }

    #[test]
    fn only_a_fresh_command_z_matches() {
        assert!(is_undo_chord(COMMAND, false, || true));
        assert!(is_undo_chord(COMMAND | (1 << 16), false, || true));
        assert!(!is_undo_chord(COMMAND, false, || false));
        assert!(!is_undo_chord(COMMAND, true, || panic!("repeat")));
        assert!(!is_undo_chord(0, false, || panic!("plain typing")));
        for extra in [17, 18, 19, 22, 23] {
            assert!(!is_undo_chord(COMMAND | (1 << extra), false, || panic!(
                "modified"
            )));
        }
    }

    #[test]
    fn deadline_is_exclusive_even_when_it_passes_during_focus_check() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.focus_delay.set(Duration::from_secs(4));
        assert!(!lease.event(&fake, 6, COMMAND, false, || true));
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Closed));
    }

    #[test]
    fn a_slow_focus_check_leaves_undo_to_the_app() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.focus_delay.set(MAX_DECISION_TIME);
        assert!(!lease.event(&fake, 6, COMMAND, false, || true));
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Closed));
    }

    #[test]
    fn deadline_removes_tap_even_without_a_key() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.now.set(lease.deadline);
        assert!(!lease.before_deadline(&fake));
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Closed));
    }

    #[test]
    fn focus_loss_removes_tap_even_without_a_key() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.focused.set(false);
        assert!(!lease.check_focus(&fake));
        fake.focused.set(true);
        assert!(!lease.event(&fake, 6, COMMAND, false, || true));
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Closed));
    }

    #[test]
    fn closed_lease_rejects_late_installation() {
        let (_, lease, mut undo, removed) = fixture();
        drop(Guard(lease.clone()));
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Closed));
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        assert!(!lease.set_removal(move || flag.store(true, Ordering::Relaxed)));
        assert!(stopped.load(Ordering::Relaxed));
    }

    #[test]
    fn undo_passes_through_if_consumer_is_gone() {
        let (fake, lease, undo, removed) = fixture();
        drop(undo);
        assert!(!lease.event(&fake, 6, COMMAND, false, || true));
        lease.finish();
        assert!(removed.load(Ordering::Relaxed));
    }

    #[test]
    fn only_requested_fresh_card_keys_are_delivered_while_the_field_stays_focused() {
        use CaughtKey::*;
        let (fake, lease, mut rx, removed) = fixture_for(&[Enter, ShiftEnter, Tab, Escape]);
        let key = |code, flags, repeat| {
            lease.event(&fake, code, flags, repeat, || {
                panic!("card must not read characters")
            })
        };
        for (code, flags, expected) in [
            (36, 0, Enter),
            (76, 1 << 21, Enter),
            (36, SHIFT, ShiftEnter),
            (76, SHIFT, ShiftEnter),
            (48, 0, Tab),
            (53, 0, Escape),
        ] {
            for modifier in [COMMAND, 1 << 18, 1 << 19, 1 << 22, 1 << 23] {
                assert!(!key(code, flags | modifier, false));
            }
            assert!(!key(code, flags, true));
            assert!(key(code, flags | (1 << 16), false));
            lease.returned();
            assert_eq!(rx.try_recv(), Ok(expected));
        }
        assert!(!key(48, SHIFT, false));
        assert!(!key(53, SHIFT, false));
        assert!(!key(6, COMMAND, false));
        assert!(!key(0, 0, false));
        fake.focused.set(false);
        assert!(!key(48, 0, false));
        assert!(removed.load(Ordering::Relaxed));
        fake.focused.set(true);
        assert!(!key(48, 0, false));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Closed));
    }

    #[test]
    fn a_card_never_swallows_an_unrequested_key_or_a_key_it_cannot_deliver() {
        use CaughtKey::*;
        for (code, flags, requested) in [
            (36, 0, Enter),
            (36, SHIFT, ShiftEnter),
            (48, 0, Tab),
            (53, 0, Escape),
        ] {
            let (fake, lease, mut rx, removed) = fixture_for(&[requested]);
            let send = |code, flags| lease.event(&fake, code, flags, false, || true);
            for (other, mods) in [(36, 0), (36, SHIFT), (48, 0), (53, 0), (6, COMMAND)] {
                if (other, mods) != (code, flags) {
                    assert!(!send(other, mods));
                }
            }
            assert!(send(code, flags));
            lease.returned();
            assert!(!send(code, flags), "pending key");
            assert_eq!(rx.try_recv(), Ok(requested));
            drop(Guard(lease.clone()));
            assert!(!send(code, flags));
            assert!(removed.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn undo_lease_leaves_escape_and_card_keys_with_the_editor() {
        let (fake, lease, mut rx, _) = fixture_for(&[CaughtKey::Undo, CaughtKey::Escape]);
        for code in [36, 48, 53] {
            assert!(!lease.event(&fake, code, 0, false, || false));
        }
        assert!(lease.event(&fake, 6, COMMAND, false, || true));
        assert_eq!(rx.try_recv(), Ok(CaughtKey::Undo));
        assert!(!lease.event(&fake, 6, COMMAND, false, || true));
    }

    #[test]
    fn disabled_or_expired_card_taps_stop_delivery_and_release_the_port() {
        for expired in [false, true] {
            let (fake, lease, mut rx, removed) = fixture_for(&[CaughtKey::Tab]);
            if expired {
                fake.now.set(lease.deadline);
            } else {
                lease.close();
            }
            assert!(!lease.event(&fake, 48, 0, false, || false));
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Closed));
            assert!(removed.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn dropping_the_card_during_delivery_defers_removal_until_callback_return() {
        let (fake, lease, mut rx, removed) = fixture_for(&[CaughtKey::Tab]);
        assert!(lease.event(&fake, 48, 0, false, || false));
        assert_eq!(rx.try_recv(), Ok(CaughtKey::Tab));
        drop(Guard(lease.clone()));
        assert!(!removed.load(Ordering::Relaxed));
        assert!(!lease.event(&fake, 48, 0, false, || false));
        lease.returned();
        lease.finish();
        assert!(removed.load(Ordering::Relaxed));
    }
}
