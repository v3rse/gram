//! Accessibility notifications as gram's `Invalidation` stream. Events carry no text.
//!
//! One observer thread (`observe` on macOS) watches the frontmost app with an `AXObserver`
//! and feeds [`AxEvent`]s into a shared [`WatchHub`], which fans the resulting
//! invalidations out to every open stream. The hub is pure so the rules below run in unit
//! tests on every target:
//!
//! - Each observer gets a new generation when the frontmost app changes. Events from an
//!   older observer are dropped, so a late notification from the app the user left can
//!   never clear or replace the focus of the app they are in now.
//! - `Text` comes only from the element that holds focus. Value changes elsewhere in the
//!   app, such as a chat transcript streaming in, wake nothing.
//! - `MacAdapter::focus` heals the tracked element with the field it verified, but only
//!   when no focus notification arrived while it ran (the `epoch` check), so a slow lookup
//!   never overwrites a newer event.

use std::sync::{Arc, Mutex, MutexGuard};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gram_core::Invalidation;

/// One notification from the observer thread, tagged with the observer's generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AxEvent<E> {
    /// Focus moved inside the observed app: `AXFocusedUIElementChanged` with its element,
    /// or `AXFocusedWindowChanged` with the element the app now reports (`None` when it
    /// reports none).
    Focused { generation: u64, element: Option<E> },
    /// `AXValueChanged` on `element`.
    ValueChanged { generation: u64, element: E },
}

struct State<E> {
    /// The observer whose events count.
    generation: u64,
    /// The observed app, once the observer thread has looked.
    pid: Option<i32>,
    /// Whether the observer thread has reported its first app since it started.
    observing: bool,
    /// The element that holds focus in `pid`, when known.
    focused: Option<E>,
    /// Bumped on every focus transition, so a heal from an older lookup is refused.
    epoch: u64,
    subscribers: Vec<UnboundedSender<Invalidation>>,
    /// Whether an observer thread is running for the subscribers.
    running: bool,
}

impl<E> State<E> {
    fn broadcast(&mut self, invalidation: Invalidation) {
        self.subscribers
            .retain(|subscriber| subscriber.unbounded_send(invalidation).is_ok());
    }

    fn forget(&mut self) {
        self.generation += 1;
        self.pid = None;
        self.observing = false;
        self.focused = None;
        self.epoch += 1;
    }
}

/// Focus tracking shared by the observer thread, every watch stream and
/// `MacAdapter::focus`.
pub struct WatchHub<E>(Arc<Mutex<State<E>>>);

impl<E> Clone for WatchHub<E> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<E> Default for WatchHub<E> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            generation: 0,
            pid: None,
            observing: false,
            focused: None,
            epoch: 0,
            subscribers: Vec::new(),
            running: false,
        })))
    }
}

impl<E> WatchHub<E> {
    fn lock(&self) -> MutexGuard<'_, State<E>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Open a stream. The second value says the caller must start the observer thread,
    /// and call [`Self::start_failed`] if it cannot.
    pub fn subscribe(&self) -> (UnboundedReceiver<Invalidation>, bool) {
        let (sender, receiver) = unbounded();
        let mut state = self.lock();
        state.subscribers.push(sender);
        let start = !state.running;
        state.running = true;
        (receiver, start)
    }

    /// The observer thread could not start: close every stream so callers see the end.
    pub fn start_failed(&self) {
        let mut state = self.lock();
        state.subscribers.clear();
        state.running = false;
        state.forget();
    }

    /// The observer thread calls this between run-loop turns. Drops closed streams; when
    /// none is left, marks the thread stopped and forgets the focus. `true` means the
    /// thread must stop observing and exit.
    pub fn should_stop(&self) -> bool {
        let mut state = self.lock();
        state
            .subscribers
            .retain(|subscriber| !subscriber.is_closed());
        if !state.subscribers.is_empty() {
            return false;
        }
        state.running = false;
        state.forget();
        true
    }

    /// The observer thread now watches `pid` (`None`: no frontmost app), whose focused
    /// element is `focused`. Returns the generation the new observer's events must carry.
    /// Emits `Focus` when the app changed, except for the first app after the thread
    /// starts, which is where the user already was.
    pub fn observe(&self, pid: Option<i32>, focused: Option<E>) -> u64 {
        let mut state = self.lock();
        state.generation += 1;
        let first = !state.observing;
        let changed = state.pid != pid;
        state.observing = true;
        state.pid = pid;
        state.focused = focused;
        state.epoch += 1;
        if changed && !first {
            state.broadcast(Invalidation::Focus);
        }
        state.generation
    }

    /// Apply one notification and send the invalidation it causes, if any.
    pub fn dispatch(&self, event: AxEvent<E>, same: impl Fn(&E, &E) -> bool) {
        let mut state = self.lock();
        let invalidation = match event {
            AxEvent::Focused {
                generation,
                element,
            } if generation == state.generation => {
                state.focused = element;
                state.epoch += 1;
                Some(Invalidation::Focus)
            }
            AxEvent::ValueChanged {
                generation,
                element,
            } if generation == state.generation => state
                .focused
                .as_ref()
                .is_some_and(|focused| same(focused, &element))
                .then_some(Invalidation::Text),
            AxEvent::Focused { .. } | AxEvent::ValueChanged { .. } => None,
        };
        if let Some(invalidation) = invalidation {
            state.broadcast(invalidation);
        }
    }

    /// Read before a focus lookup and pass to [`Self::sync_focused`] after it.
    pub fn epoch(&self) -> u64 {
        self.lock().epoch
    }

    /// `MacAdapter::focus` verified that `element` in `pid` holds focus. Track it when a
    /// watch is running for that app and no focus notification arrived since `epoch`.
    pub fn sync_focused(&self, epoch: u64, pid: i32, element: E) {
        let mut state = self.lock();
        if state.running && state.epoch == epoch && state.pid == Some(pid) {
            state.focused = Some(element);
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on_stream;

    use super::*;

    const CHAT: i32 = 100;
    const BROWSER: i32 = 200;
    const COMPOSER: u64 = 1;
    const TRANSCRIPT: u64 = 2;
    const POPUP: u64 = 3;
    const ADDRESS_BAR: u64 = 4;

    fn same(a: &u64, b: &u64) -> bool {
        a == b
    }

    /// Every invalidation queued on `stream` so far.
    fn drain(stream: &mut UnboundedReceiver<Invalidation>) -> Vec<Invalidation> {
        let mut seen = Vec::new();
        while let Ok(invalidation) = stream.try_recv() {
            seen.push(invalidation);
        }
        seen
    }

    fn started(hub: &WatchHub<u64>) -> UnboundedReceiver<Invalidation> {
        let (stream, start) = hub.subscribe();
        assert!(start);
        stream
    }

    fn focused(generation: u64, element: u64) -> AxEvent<u64> {
        AxEvent::Focused {
            generation,
            element: Some(element),
        }
    }

    fn value(generation: u64, element: u64) -> AxEvent<u64> {
        AxEvent::ValueChanged {
            generation,
            element,
        }
    }

    #[test]
    fn typing_in_the_focused_field_is_text_and_background_changes_are_ignored() {
        let hub = WatchHub::default();
        let mut stream = started(&hub);
        let generation = hub.observe(Some(CHAT), Some(COMPOSER));
        // The first app after start is where the user already was: no event.
        assert_eq!(drain(&mut stream), []);

        hub.dispatch(value(generation, COMPOSER), same);
        // A transcript streaming in must not restart the pause again and again (#132).
        for _ in 0..5 {
            hub.dispatch(value(generation, TRANSCRIPT), same);
        }
        assert_eq!(drain(&mut stream), [Invalidation::Text]);
    }

    #[test]
    fn a_late_event_from_the_app_the_user_left_cannot_clear_the_new_focus() {
        let hub = WatchHub::default();
        let mut stream = started(&hub);
        let chat = hub.observe(Some(CHAT), Some(COMPOSER));
        let browser = hub.observe(Some(BROWSER), Some(ADDRESS_BAR));
        assert_eq!(drain(&mut stream), [Invalidation::Focus]);

        // The chat app's observer reports focus leaving its window after the switch.
        hub.dispatch(
            AxEvent::Focused {
                generation: chat,
                element: None,
            },
            same,
        );
        hub.dispatch(value(chat, COMPOSER), same);
        assert_eq!(drain(&mut stream), []);

        // Typing in the browser still counts.
        hub.dispatch(value(browser, ADDRESS_BAR), same);
        assert_eq!(drain(&mut stream), [Invalidation::Text]);
    }

    #[test]
    fn a_transient_focus_is_healed_back_to_the_verified_field() {
        let hub = WatchHub::default();
        let mut stream = started(&hub);
        let generation = hub.observe(Some(CHAT), Some(COMPOSER));

        // A completion popup takes focus, then the app hands it back without a
        // notification. Typing in the composer is dropped until focus() heals.
        hub.dispatch(focused(generation, POPUP), same);
        assert_eq!(drain(&mut stream), [Invalidation::Focus]);
        hub.dispatch(value(generation, COMPOSER), same);
        assert_eq!(drain(&mut stream), []);

        let epoch = hub.epoch();
        hub.sync_focused(epoch, CHAT, COMPOSER);
        hub.dispatch(value(generation, COMPOSER), same);
        hub.dispatch(value(generation, POPUP), same);
        assert_eq!(drain(&mut stream), [Invalidation::Text]);
    }

    #[test]
    fn a_heal_never_overwrites_a_newer_focus_event_or_another_app() {
        let hub = WatchHub::default();
        let mut stream = started(&hub);
        let generation = hub.observe(Some(CHAT), Some(COMPOSER));

        // focus() starts its lookup, then focus moves to the popup before it ends.
        let epoch = hub.epoch();
        hub.dispatch(focused(generation, POPUP), same);
        hub.sync_focused(epoch, CHAT, COMPOSER);
        hub.dispatch(value(generation, POPUP), same);
        hub.dispatch(value(generation, COMPOSER), same);
        assert_eq!(
            drain(&mut stream),
            [Invalidation::Focus, Invalidation::Text]
        );

        // A lookup that saw another app's field does not move this app's focus.
        let epoch = hub.epoch();
        hub.sync_focused(epoch, BROWSER, ADDRESS_BAR);
        hub.dispatch(value(generation, POPUP), same);
        assert_eq!(drain(&mut stream), [Invalidation::Text]);
    }

    #[test]
    fn switching_apps_is_one_focus_event_and_resets_the_focused_element() {
        let hub = WatchHub::default();
        let mut stream = started(&hub);
        let chat = hub.observe(Some(CHAT), Some(COMPOSER));
        let browser = hub.observe(Some(BROWSER), None);
        assert_eq!(drain(&mut stream), [Invalidation::Focus]);
        assert_ne!(chat, browser);

        // Nothing focused is known in the browser: no value change counts yet.
        hub.dispatch(value(browser, ADDRESS_BAR), same);
        assert_eq!(drain(&mut stream), []);
        hub.dispatch(focused(browser, ADDRESS_BAR), same);
        hub.dispatch(value(browser, ADDRESS_BAR), same);
        assert_eq!(
            drain(&mut stream),
            [Invalidation::Focus, Invalidation::Text]
        );

        // Observing the same app again (a new observer) is not a focus change.
        hub.observe(Some(BROWSER), Some(ADDRESS_BAR));
        assert_eq!(drain(&mut stream), []);
    }

    #[test]
    fn every_stream_gets_each_event_and_the_last_one_closing_stops_the_thread() {
        let hub = WatchHub::default();
        let mut first = started(&hub);
        let (mut second, start) = hub.subscribe();
        assert!(!start, "one observer thread serves every stream");
        let generation = hub.observe(Some(CHAT), Some(COMPOSER));
        hub.dispatch(value(generation, COMPOSER), same);
        assert_eq!(drain(&mut first), [Invalidation::Text]);
        assert_eq!(drain(&mut second), [Invalidation::Text]);

        drop(first);
        assert!(!hub.should_stop());
        hub.dispatch(value(generation, COMPOSER), same);
        assert_eq!(drain(&mut second), [Invalidation::Text]);

        drop(second);
        assert!(hub.should_stop());
        // Stopped: a heal is ignored and the old observer's events are stale.
        let epoch = hub.epoch();
        hub.sync_focused(epoch, CHAT, COMPOSER);
        let mut third = started(&hub);
        hub.dispatch(value(generation, COMPOSER), same);
        assert_eq!(drain(&mut third), []);
        // The restarted thread's first app is silent again.
        let generation = hub.observe(Some(CHAT), Some(COMPOSER));
        assert_eq!(drain(&mut third), []);
        hub.dispatch(value(generation, COMPOSER), same);
        assert_eq!(drain(&mut third), [Invalidation::Text]);
    }

    #[test]
    fn a_thread_that_cannot_start_ends_every_stream() {
        let hub = WatchHub::<u64>::default();
        let stream = started(&hub);
        hub.start_failed();
        assert_eq!(block_on_stream(stream).collect::<Vec<_>>(), []);
        let (_stream, start) = hub.subscribe();
        assert!(start);
    }

    #[test]
    fn a_focus_change_inside_the_app_is_a_focus_event() {
        let hub = WatchHub::default();
        let mut stream = started(&hub);
        let generation = hub.observe(Some(CHAT), Some(COMPOSER));
        hub.dispatch(focused(generation, TRANSCRIPT), same);
        hub.dispatch(
            AxEvent::Focused {
                generation,
                element: None,
            },
            same,
        );
        assert_eq!(
            drain(&mut stream),
            [Invalidation::Focus, Invalidation::Focus]
        );
    }
}
