//! Carbon registrations for the shortcuts selected at daemon startup.

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use gram_core::{Chord, HotkeyPolicy, Hotkeys, Trigger};

use crate::platform;

#[cfg(target_os = "macos")]
pub(super) mod layout;

/// Check again at dispatch because a press can arrive before the layout notification.
pub(super) fn allowed(
    policy: HotkeyPolicy,
    chord: &Chord,
    label: impl Fn(&Chord) -> String,
) -> bool {
    platform::check_shortcut(policy, chord, &label(chord)).is_ok()
}

/// The observer owns the only strong reference to its queued retry. A fresh
/// layout, a successful release or dropping the observer invalidates it.
pub(super) fn with_retries(
    mut refresh: impl FnMut() -> bool,
    schedule: impl Fn(Duration, Weak<()>),
) -> impl FnMut() {
    const FIRST: Duration = Duration::from_millis(100);
    let mut delay = FIRST;
    let mut pending = None;
    move || {
        drop(pending.take());
        if refresh() {
            let token = Arc::new(());
            schedule(delay, Arc::downgrade(&token));
            pending = Some(token);
            delay = (delay * 2).min(Duration::from_secs(5));
        } else {
            delay = FIRST;
        }
    }
}

pub(super) struct Bindings<Id> {
    pub(super) release_errors: Vec<(Trigger, String)>,
    pub(super) review_labels: [Option<String>; 3],
    keys: Hotkeys,
    policy: HotkeyPolicy,
    ids: [Option<Id>; 3],
}

impl<Id: Copy> Bindings<Id> {
    pub(super) fn new(keys: Hotkeys, policy: HotkeyPolicy) -> Self {
        Self {
            keys,
            policy,
            ids: [None; 3],
            release_errors: Vec::new(),
            review_labels: Default::default(),
        }
    }

    pub(super) fn refresh(
        &mut self,
        label: impl Fn(&Chord) -> String,
        mut register: impl FnMut(Trigger, rune::Shortcut) -> Option<Id>,
        mut unregister: impl FnMut(Id) -> bool,
    ) -> [Option<String>; 3] {
        self.release_errors.clear();
        std::array::from_fn(|index| {
            let trigger = Trigger::ALL[index];
            let chord = self.keys.get(trigger);
            let id = &mut self.ids[index];
            let display = label(chord);
            self.review_labels[index] = None;
            if platform::check_shortcut(self.policy, chord, &display).is_err() {
                // Rune retains the handler on failure. Keep the ID to retry the
                // release, but never advertise or dispatch a reserved shortcut.
                if let Some(active) = *id {
                    if unregister(active) {
                        *id = None;
                    } else {
                        self.release_errors.push((trigger, display));
                    }
                }
                return None;
            }
            if id.is_none() {
                *id = register(trigger, chord.to_string().parse().ok()?);
            }
            // Compare physical keys across layouts. Settings translates on draw.
            self.review_labels[index] = id.map(|_| display);
            id.map(|_| platform::mac_chord_label(chord, chord.key()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAC_POLICY;

    fn us(chord: &Chord) -> String {
        platform::mac_chord_label(chord, chord.key())
    }

    fn dvorak(chord: &Chord) -> String {
        platform::mac_chord_label(
            chord,
            match chord.key() {
                "E" => ".",
                "." => "V",
                "," => "W",
                key => key,
            },
        )
    }

    #[test]
    fn dispatch_checks_the_command_table_even_before_the_notification() {
        let chord = Chord::parse("Cmd+E").unwrap();
        let dvorak_qwerty_command = |key: &Chord| {
            if key.super_key() {
                us(key)
            } else {
                dvorak(key)
            }
        };
        assert!(allowed(MAC_POLICY, &chord, us));
        assert!(!allowed(MAC_POLICY, &chord, dvorak));
        assert!(allowed(MAC_POLICY, &chord, dvorak_qwerty_command));
    }

    #[test]
    fn switching_layout_releases_cancel_and_restores_the_saved_shortcut() {
        let mut keys = MAC_POLICY.defaults();
        keys.set(Trigger::Fix, Chord::parse("Cmd+E").unwrap());
        let mut bindings = Bindings::new(keys.clone(), MAC_POLICY);
        let mut next = 0;
        let mut register = |_, _: rune::Shortcut| {
            next += 1;
            Some(next)
        };
        let initial = bindings.refresh(us, &mut register, |_| unreachable!());
        assert_eq!(initial[0].as_deref(), Some("Cmd+E"));
        assert_eq!(bindings.ids, [Some(1), Some(2), Some(3)]);

        let mut released = Vec::new();
        let active = bindings.refresh(dvorak, &mut register, |id| {
            released.push(id);
            true
        });
        assert_eq!(released, [1]);
        assert_eq!(active, [None, initial[1].clone(), initial[2].clone()]);
        assert_eq!(
            bindings.review_labels,
            [None, Some("Ctrl+Shift+V".into()), Some("Ctrl+W".into())]
        );
        assert_eq!(
            bindings.refresh(us, &mut register, |_| unreachable!()),
            initial
        );
        assert_eq!(bindings.ids, [Some(4), Some(2), Some(3)]);
        assert_eq!(bindings.review_labels, initial);
        assert_eq!(bindings.keys, keys);
    }

    #[test]
    fn switching_layout_keeps_valid_defaults_and_retries_only_missing_bindings() {
        let keys = MAC_POLICY.defaults();
        let mut bindings = Bindings::new(keys.clone(), MAC_POLICY);
        let mut attempts = Vec::new();
        let mut register = |trigger, _: rune::Shortcut| {
            attempts.push(trigger);
            (attempts.len() != 2).then_some(attempts.len())
        };
        let initial = bindings.refresh(us, &mut register, |_| unreachable!());
        assert_eq!(initial[1], None);
        assert_eq!(bindings.review_labels, initial);
        let active = bindings.refresh(dvorak, &mut register, |_| unreachable!());
        assert_eq!(bindings.ids, [Some(1), Some(4), Some(3)]);
        assert_eq!(
            active,
            MAC_POLICY.default_chords.map(|chord| Some(chord.into()))
        );
        assert_eq!(
            bindings.review_labels,
            ["Ctrl+V", "Ctrl+Shift+V", "Ctrl+W"].map(|key| Some(key.to_owned()))
        );
        for layout in [dvorak as fn(&Chord) -> String, us] {
            assert_eq!(
                bindings.refresh(layout, &mut register, |_| unreachable!()),
                active
            );
        }
        assert_eq!(
            attempts,
            [
                Trigger::Fix,
                Trigger::Review,
                Trigger::Rewrite,
                Trigger::Review
            ]
        );
    }

    #[test]
    fn failed_release_retries_without_another_layout_notification() {
        use std::cell::{Cell, RefCell};

        let mut keys = MAC_POLICY.defaults();
        keys.set(Trigger::Fix, Chord::parse("Cmd+E").unwrap());
        let mut bindings = Bindings::new(keys, MAC_POLICY);
        let layout = Cell::new(us as fn(&Chord) -> String);
        let attempts = Cell::new(0);
        let queued = RefCell::new(Vec::new());
        let mut refresh = with_retries(
            || {
                let active = bindings.refresh(
                    layout.get(),
                    |trigger, _| Some(trigger),
                    |id| {
                        assert_eq!(id, Trigger::Fix);
                        attempts.set(attempts.get() + 1);
                        attempts.get() > 1
                    },
                );
                assert_eq!(active[0].is_none(), attempts.get() > 0);
                !bindings.release_errors.is_empty()
            },
            |_, token| queued.borrow_mut().push(token),
        );
        refresh();
        assert!(queued.borrow().is_empty());
        layout.set(dvorak);
        refresh();
        assert_eq!(attempts.get(), 1);
        let token = queued
            .borrow_mut()
            .pop()
            .expect("queue a main-thread retry");
        if token.upgrade().is_some() {
            refresh();
        }
        assert_eq!(attempts.get(), 2);
        assert!(queued.borrow().is_empty());
        drop(refresh);
        assert!(bindings.release_errors.is_empty());
        assert_eq!(
            bindings.ids,
            [None, Some(Trigger::Review), Some(Trigger::Rewrite)]
        );
    }

    #[test]
    fn failed_release_backoff_stops_on_reversal_and_teardown() {
        use std::cell::{Cell, RefCell};

        let mut keys = MAC_POLICY.defaults();
        keys.set(Trigger::Fix, Chord::parse("Cmd+E").unwrap());
        let mut bindings = Bindings::new(keys, MAC_POLICY);
        let layout = Cell::new(us as fn(&Chord) -> String);
        let queued = RefCell::new(None);
        let mut refresh = with_retries(
            || {
                let active = bindings.refresh(layout.get(), |trigger, _| Some(trigger), |_| false);
                if active[0].is_none() {
                    assert_eq!(bindings.release_errors, [(Trigger::Fix, "Cmd+.".into())]);
                }
                !bindings.release_errors.is_empty()
            },
            |delay, token| *queued.borrow_mut() = Some((delay, token)),
        );
        refresh();
        layout.set(dvorak);
        refresh();
        for ms in [100, 200, 400, 800, 1600, 3200, 5000, 5000] {
            let (delay, token) = queued.borrow_mut().take().unwrap();
            assert_eq!(delay, Duration::from_millis(ms));
            assert!(token.upgrade().is_some());
            refresh();
            assert!(token.upgrade().is_none());
        }
        let (_, stale) = queued.borrow_mut().take().unwrap();
        layout.set(us);
        refresh();
        assert!(stale.upgrade().is_none());
        assert!(queued.borrow().is_none());
        layout.set(dvorak);
        refresh();
        let (delay, last) = queued.borrow_mut().take().unwrap();
        assert_eq!(delay, Duration::from_millis(100));
        drop(refresh);
        assert!(last.upgrade().is_none());
    }

    #[test]
    fn switching_layout_keeps_a_failed_release_inactive_until_it_can_retry() {
        let mut keys = MAC_POLICY.defaults();
        keys.set(Trigger::Fix, Chord::parse("Cmd+E").unwrap());
        let mut bindings = Bindings::new(keys, MAC_POLICY);
        bindings.refresh(us, |trigger, _| Some(trigger), |_| unreachable!());
        for success in [false, true] {
            let active = bindings.refresh(
                dvorak,
                |_, _| unreachable!(),
                |id| {
                    assert_eq!(id, Trigger::Fix);
                    success
                },
            );
            assert_eq!(active[0], None);
            assert_eq!(bindings.ids[0], (!success).then_some(Trigger::Fix));
        }
        // A failed attempt to restore Fix must not disturb Review or Rewrite.
        let active = bindings.refresh(us, |_, _| None, |_| unreachable!());
        assert_eq!(
            active,
            [None, Some("Ctrl+Shift+.".into()), Some("Ctrl+,".into())]
        );
        let active = bindings.refresh(us, |trigger, _| Some(trigger), |_| unreachable!());
        assert_eq!(active[0].as_deref(), Some("Cmd+E"));
    }

    #[test]
    fn mac_shortcuts_report_only_registered_keys_in_action_order() {
        let mut keys = MAC_POLICY.defaults();
        let labels = Bindings::new(keys.clone(), MAC_POLICY).refresh(
            us,
            |trigger, shortcut| {
                let expected = match trigger {
                    Trigger::Fix => "ctrl+period",
                    Trigger::Review => "ctrl+shift+period",
                    Trigger::Rewrite => "ctrl+comma",
                };
                assert_eq!(shortcut.to_string(), expected);
                (trigger != Trigger::Fix).then_some(())
            },
            |_| unreachable!(),
        );
        assert_eq!(
            labels,
            [None, Some("Ctrl+Shift+.".into()), Some("Ctrl+,".into())]
        );

        keys.set(Trigger::Fix, Chord::parse("Super+Alt+F").unwrap());
        let labels =
            Bindings::new(keys, MAC_POLICY).refresh(us, |_, _| Some(()), |_| unreachable!());
        assert_eq!(labels[0].as_deref(), Some("Cmd+Option+F"));
    }
}
