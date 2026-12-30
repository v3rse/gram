//! Capture requested card keys or one Undo while the original field still has focus.

#[cfg(target_os = "macos")]
pub(crate) mod native;

use std::{
    sync::{Arc, Mutex, Weak},
    time::Instant,
};

use futures::{StreamExt, channel::mpsc, stream};
use gram_core::{
    CaughtKey,
    platform::{EventStream, FieldId, PlatformError, PlatformResult},
};

// CGEvent's device-independent modifier bits. Caps Lock and device bits do not
// change the shortcut. Shift+Cmd+Z goes to the app as Redo.
const SHIFT: u64 = 1 << 17;
const COMMAND: u64 = 1 << 20;
const MODIFIER_MASK: u64 = COMMAND | SHIFT | (1 << 18) | (1 << 19) | (1 << 22) | (1 << 23);

fn is_undo_chord(flags: u64, repeat: bool, is_z: impl FnOnce() -> bool) -> bool {
    flags & MODIFIER_MASK == COMMAND && !repeat && is_z()
}

/// The native focus check reads metadata only. Tests supply a clock and focus without
/// installing a tap or asking for desktop permissions.
trait Context {
    fn now(&self) -> Instant;
    /// Only local state, Secure Event Input and the frontmost PID. No AX IPC.
    fn can_capture(&self) -> bool;
    /// Full field verification, off the tap run loop.
    fn verify_field(&self) -> PlatformResult<()>;
}

/// Dropping the installed tap invalidates its port.
trait Tap: Send {
    fn enabled(&self) -> bool;
}

struct Lease {
    undo: bool,
    state: Mutex<State>,
}

struct State {
    deadline: Instant,
    keys: Vec<CaughtKey>,
    sender: Option<mpsc::UnboundedSender<CaughtKey>>,
    delivering: bool,
    tap: Option<Box<dyn Tap>>,
}

impl State {
    fn running(&self, now: Instant) -> bool {
        self.sender.is_some()
            && now < self.deadline
            && self.tap.as_ref().is_some_and(|tap| tap.enabled())
    }
}

/// A tone change or stream completion transfers ownership of the same tap
/// and pending actions. Only streams keep this guard alive after installation.
struct Guard {
    field: FieldId,
    lease: Arc<Lease>,
    events: Mutex<mpsc::UnboundedReceiver<CaughtKey>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.lease.close();
    }
}

impl Guard {
    fn new(field: FieldId, lease: Arc<Lease>, events: mpsc::UnboundedReceiver<CaughtKey>) -> Self {
        Self {
            field,
            lease,
            events: Mutex::new(events),
        }
    }

    fn stream(self: Arc<Self>) -> EventStream<CaughtKey> {
        stream::poll_fn(move |cx| self.events.lock().unwrap().poll_next_unpin(cx)).boxed()
    }
}

#[derive(Default)]
pub(crate) struct RewriteTap(Mutex<Weak<Guard>>);

impl RewriteTap {
    fn renew(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Instant,
        now: impl FnOnce() -> Instant,
    ) -> Option<EventStream<CaughtKey>> {
        // Only Rewrite requests Tab. Never reuse a card tap for Undo or
        // another field, even when both fields belong to the same process.
        if !keys.contains(&CaughtKey::Tab) {
            return None;
        }
        let guard = self.0.lock().unwrap().upgrade()?;
        if guard.field != *field {
            return None;
        }
        {
            let mut state = guard.lease.state.lock().unwrap();
            let now = now();
            if !state.running(now) || now >= deadline {
                drop(state);
                guard.lease.close();
                return None;
            }
            state.deadline = deadline;
            state.keys = keys.to_vec();
        }
        Some(guard.stream())
    }

    fn subscribe(&self, guard: Guard) -> EventStream<CaughtKey> {
        let guard = Arc::new(guard);
        if guard
            .lease
            .state
            .lock()
            .unwrap()
            .keys
            .contains(&CaughtKey::Tab)
        {
            *self.0.lock().unwrap() = Arc::downgrade(&guard);
        }
        guard.stream()
    }
}

impl Lease {
    fn new(deadline: Instant, keys: &[CaughtKey]) -> (Self, mpsc::UnboundedReceiver<CaughtKey>) {
        // Only fresh requested actions, never text or auto-repeat. A pending
        // Tab must not fill the channel and send the next Return to the app.
        let (sender, receiver) = mpsc::unbounded();
        let lease = Self {
            undo: keys.contains(&CaughtKey::Undo),
            state: Mutex::new(State {
                deadline,
                keys: keys.to_vec(),
                sender: Some(sender),
                delivering: false,
                tap: None,
            }),
        };
        (lease, receiver)
    }

    fn set_tap(&self, tap: impl Tap + 'static) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.sender.is_some() {
            state.tap = Some(Box::new(tap));
            return true;
        }
        false
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        let sender = state.sender.take();
        // Core can drop its stream as soon as the send wakes it. In that case the
        // worker removes the port after Core Graphics processes the callback return.
        let tap = if state.delivering {
            None
        } else {
            state.tap.take()
        };
        drop(state);
        drop(sender);
        drop(tap);
    }

    fn returned(&self) {
        self.state.lock().unwrap().delivering = false;
    }

    fn finish(&self) {
        self.returned();
        self.close();
    }

    fn before_deadline(&self, context: &impl Context) -> bool {
        let state = self.state.lock().unwrap();
        if state.sender.is_some() && context.now() < state.deadline {
            return true;
        }
        drop(state);
        self.close();
        false
    }

    // Only check the port after installation and outside the callback. A
    // timeout notification arrives with the tap disabled by definition.
    fn running(&self, context: &impl Context) -> bool {
        if self.state.lock().unwrap().running(context.now()) {
            return true;
        }
        self.close();
        false
    }

    fn check_focus(&self, context: &impl Context) -> bool {
        if !self.before_deadline(context) {
            return false;
        }
        // A busy editor can miss a metadata request. Retry that request once
        // off the tap thread. Never retry a denial or a change of focus.
        let mut verified = context.verify_field();
        if verified == Err(PlatformError::Unavailable) && self.eligible(context) {
            verified = context.verify_field();
        }
        if verified.is_err() {
            self.close();
            return false;
        }
        self.eligible(context)
    }

    fn eligible(&self, context: &impl Context) -> bool {
        if self.before_deadline(context) && context.can_capture() {
            return true;
        }
        self.close();
        false
    }

    fn disabled(&self, context: &impl Context, timeout: bool, enable: impl FnOnce() -> bool) {
        if !timeout || !self.eligible(context) || !enable() {
            self.close();
        }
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
        if self.undo {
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
        Some(key)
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
        // Check Secure Event Input before even resolving the Undo shortcut.
        if !self.eligible(context) {
            return false;
        }
        let Some(key) = self.requested_key(code, flags, repeat, is_z) else {
            return false;
        };
        let mut state = self.state.lock().unwrap();
        if !state.keys.contains(&key) {
            return false;
        }
        if context.now() >= state.deadline {
            drop(state);
            self.close();
            return false;
        }
        let Some(sender) = &mut state.sender else {
            return false;
        };
        if sender.unbounded_send(key).is_err() {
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
        time::Duration,
    };

    use super::*;

    struct FakeTap {
        enabled: Arc<AtomicBool>,
        removed: Arc<AtomicBool>,
    }

    impl Tap for FakeTap {
        fn enabled(&self) -> bool {
            self.enabled.load(Ordering::Relaxed)
        }
    }

    impl Drop for FakeTap {
        fn drop(&mut self) {
            self.removed.store(true, Ordering::Relaxed);
        }
    }

    struct Fake {
        tap_enabled: Arc<AtomicBool>,
        now: Cell<Instant>,
        focused: Cell<bool>,
        secure: Cell<bool>,
        frontmost: Cell<bool>,
        focus_delay: Cell<Duration>,
        failure: Cell<Option<PlatformError>>,
    }

    impl Context for Fake {
        fn now(&self) -> Instant {
            self.now.get()
        }

        fn can_capture(&self) -> bool {
            !self.secure.get() && self.frontmost.get()
        }

        fn verify_field(&self) -> PlatformResult<()> {
            self.now.set(self.now.get() + self.focus_delay.get());
            if let Some(error) = self.failure.take() {
                return Err(error);
            }
            self.focused
                .get()
                .then_some(())
                .ok_or(PlatformError::Changed)
        }
    }

    fn fixture() -> (
        Fake,
        Arc<Lease>,
        mpsc::UnboundedReceiver<CaughtKey>,
        Arc<AtomicBool>,
    ) {
        fixture_for(&[CaughtKey::Undo])
    }

    fn fixture_for(
        keys: &[CaughtKey],
    ) -> (
        Fake,
        Arc<Lease>,
        mpsc::UnboundedReceiver<CaughtKey>,
        Arc<AtomicBool>,
    ) {
        let now = Instant::now();
        let fake = Fake {
            tap_enabled: Arc::new(AtomicBool::new(true)),
            now: Cell::new(now),
            focused: Cell::new(true),
            secure: Cell::new(false),
            frontmost: Cell::new(true),
            focus_delay: Cell::default(),
            failure: Cell::default(),
        };
        let (lease, undo) = Lease::new(now + Duration::from_secs(4), keys);
        let removed = Arc::new(AtomicBool::new(false));
        assert!(lease.set_tap(FakeTap {
            enabled: fake.tap_enabled.clone(),
            removed: removed.clone(),
        }));
        (fake, Arc::new(lease), undo, removed)
    }

    #[test]
    fn slow_accessibility_never_delays_or_leaks_return() {
        let (fake, lease, mut rx, removed) = fixture_for(&[CaughtKey::Enter]);
        fake.focus_delay.set(Duration::from_millis(100));
        let before = fake.now();
        assert!(lease.event(&fake, 36, 0, false, || unreachable!()));
        assert_eq!(fake.now(), before, "the tap waited for Accessibility");
        assert_eq!(rx.try_recv(), Ok(CaughtKey::Enter));
        assert!(!removed.load(Ordering::Relaxed));
    }

    #[test]
    fn a_missed_focus_reply_can_recover_but_a_denial_releases_return() {
        let (fake, lease, mut rx, removed) = fixture_for(&[CaughtKey::Enter]);
        fake.failure.set(Some(PlatformError::Unavailable));
        assert!(lease.check_focus(&fake));
        assert!(lease.event(&fake, 36, 0, false, || unreachable!()));
        lease.returned();
        assert_eq!(rx.try_recv(), Ok(CaughtKey::Enter));
        fake.failure.set(Some(PlatformError::AccessDenied));
        assert!(!lease.check_focus(&fake));
        assert!(!lease.event(&fake, 36, 0, false, || unreachable!()));
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Closed));
    }

    #[test]
    fn rapid_tabs_do_not_let_return_through_while_core_is_busy() {
        use CaughtKey::*;
        let (fake, lease, mut rx, _) = fixture_for(&[Tab, Enter]);
        for code in [48, 48, 48, 36] {
            assert!(lease.event(&fake, code, 0, false, || unreachable!()));
            lease.returned();
        }
        for key in [Tab, Tab, Tab, Enter] {
            assert_eq!(rx.try_recv(), Ok(key));
        }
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
        assert!(!lease.check_focus(&fake));
        assert!(!lease.event(&fake, 6, COMMAND, false, || true));
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Closed));
    }

    #[test]
    fn secure_input_or_another_app_ends_capture_before_return() {
        for secure in [true, false] {
            let (fake, lease, mut rx, removed) = fixture_for(&[CaughtKey::Enter]);
            fake.secure.set(secure);
            fake.frontmost.set(secure);
            assert!(!lease.event(&fake, 36, 0, false, || unreachable!()));
            assert!(removed.load(Ordering::Relaxed));
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Closed));
        }
    }

    #[test]
    fn secure_input_skips_even_undo_layout_lookup() {
        let (fake, lease, _, removed) = fixture();
        fake.secure.set(true);
        assert!(!lease.event(&fake, 6, COMMAND, false, || panic!("secure input")));
        assert!(removed.load(Ordering::Relaxed));
    }

    #[test]
    fn only_a_live_timeout_can_resume_the_same_tap() {
        for (timeout, secure, enabled) in [
            (true, false, true),
            (true, false, false),
            (true, true, true),
            (false, false, true),
        ] {
            let (fake, lease, mut rx, removed) = fixture_for(&[CaughtKey::Enter]);
            fake.secure.set(secure);
            lease.disabled(&fake, timeout, || {
                assert!(timeout && !secure);
                enabled
            });
            let resumed = timeout && !secure && enabled;
            assert_eq!(removed.load(Ordering::Relaxed), !resumed);
            assert_eq!(lease.event(&fake, 36, 0, false, || unreachable!()), resumed);
            assert_eq!(rx.try_recv().ok(), resumed.then_some(CaughtKey::Enter));
        }
    }

    #[test]
    fn a_silently_disabled_rewrite_tap_ends_without_an_event_or_renewal() {
        use CaughtKey::*;
        let keys = [Tab, Enter, Escape];
        for renew in [false, true] {
            let (fake, lease, events, removed) = fixture_for(&keys);
            let field = FieldId("editor".into());
            let cache = RewriteTap::default();
            lease.state.lock().unwrap().deadline = fake.now() + Duration::from_secs(30);
            let mut stream = cache.subscribe(Guard::new(field.clone(), lease.clone(), events));
            assert!(lease.running(&fake));
            fake.now.set(fake.now() + Duration::from_secs(29));
            fake.tap_enabled.store(false, Ordering::Relaxed);
            if renew {
                let deadline = fake.now() + Duration::from_secs(60);
                assert!(
                    cache
                        .renew(&field, &keys, deadline, || fake.now())
                        .is_none()
                );
            } else {
                assert!(!lease.running(&fake));
            }
            assert!(removed.load(Ordering::Relaxed));
            assert_eq!(futures::FutureExt::now_or_never(stream.next()), Some(None));
            assert!(!lease.event(&fake, 36, 0, false, || unreachable!()));
        }
    }

    #[test]
    fn rewrite_renewal_preserves_queued_keys_and_the_new_deadline() {
        use CaughtKey::*;
        let keys = [Tab, Enter];
        let field = FieldId("editor".into());
        let cache = RewriteTap::default();
        let (fake, lease, events, removed) = fixture_for(&keys);
        let mut stream = cache.subscribe(Guard::new(field.clone(), lease.clone(), events));
        for _ in 0..4 {
            assert!(lease.event(&fake, 48, 0, false, || unreachable!()));
            lease.returned();
        }
        assert!(lease.event(&fake, 36, 0, false, || unreachable!()));
        lease.returned();
        for _ in 0..4 {
            assert_eq!(futures::executor::block_on(stream.next()), Some(Tab));
            let now = fake.now();
            stream = cache
                .renew(&field, &keys, now + Duration::from_secs(6), || now)
                .unwrap();
            fake.now.set(now + Duration::from_secs(2));
            assert!(lease.before_deadline(&fake));
            assert!(!removed.load(Ordering::Relaxed));
        }
        assert_eq!(futures::executor::block_on(stream.next()), Some(Enter));
        assert!(lease.event(&fake, 36, 0, false, || unreachable!()));
        lease.returned();
        drop(stream);
        assert!(removed.load(Ordering::Relaxed));
        assert!(!lease.event(&fake, 36, 0, false, || unreachable!()));
    }

    #[test]
    fn deadline_removes_tap_even_without_a_key() {
        let (fake, lease, mut undo, removed) = fixture();
        fake.now.set(lease.state.lock().unwrap().deadline);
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
        lease.close();
        assert!(removed.load(Ordering::Relaxed));
        assert_eq!(undo.try_recv(), Err(mpsc::TryRecvError::Closed));
        let stopped = Arc::new(AtomicBool::new(false));
        assert!(!lease.set_tap(FakeTap {
            enabled: Arc::new(AtomicBool::new(true)),
            removed: stopped.clone(),
        }));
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
        assert!(!lease.check_focus(&fake));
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
            assert_eq!(rx.try_recv(), Ok(requested));
            lease.close();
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
            let (fake, lease, mut rx, removed) = fixture_for(&[CaughtKey::Enter]);
            if expired {
                fake.now.set(lease.state.lock().unwrap().deadline);
            } else {
                lease.close();
            }
            lease.disabled(&fake, true, || panic!("cannot revive a dead tap"));
            assert!(!lease.event(&fake, 36, 0, false, || false));
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Closed));
            assert!(removed.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn dropping_the_card_during_delivery_defers_removal_until_callback_return() {
        let (fake, lease, rx, removed) = fixture_for(&[CaughtKey::Tab]);
        let guard = Guard::new(FieldId("editor".into()), lease.clone(), rx);
        assert!(lease.event(&fake, 48, 0, false, || false));
        assert_eq!(guard.events.lock().unwrap().try_recv(), Ok(CaughtKey::Tab));
        drop(guard);
        assert!(!removed.load(Ordering::Relaxed));
        assert!(!lease.event(&fake, 48, 0, false, || false));
        lease.returned();
        lease.finish();
        assert!(removed.load(Ordering::Relaxed));
    }
}
