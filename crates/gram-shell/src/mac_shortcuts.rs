//! Carbon registrations for the shortcuts selected at daemon startup.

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

pub(super) struct Bindings<Id> {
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
        }
    }

    pub(super) fn refresh(
        &mut self,
        label: impl Fn(&Chord) -> String,
        mut register: impl FnMut(Trigger, rune::Shortcut) -> Option<Id>,
        mut unregister: impl FnMut(Id) -> bool,
    ) -> [Option<String>; 3] {
        std::array::from_fn(|index| {
            let trigger = Trigger::ALL[index];
            let chord = self.keys.get(trigger);
            let id = &mut self.ids[index];
            if !allowed(self.policy, chord, &label) {
                // Rune retains the handler on failure. Keep the ID to retry the
                // release, but never advertise or dispatch a reserved shortcut.
                if let Some(active) = *id
                    && unregister(active)
                {
                    *id = None;
                }
                return None;
            }
            if id.is_none() {
                *id = register(trigger, chord.to_string().parse().ok()?);
            }
            // Compare physical keys across layouts. Settings translates on draw.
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
            bindings.refresh(us, &mut register, |_| unreachable!()),
            initial
        );
        assert_eq!(bindings.ids, [Some(4), Some(2), Some(3)]);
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
        let active = bindings.refresh(dvorak, &mut register, |_| unreachable!());
        assert_eq!(bindings.ids, [Some(1), Some(4), Some(3)]);
        assert_eq!(
            active,
            MAC_POLICY.default_chords.map(|chord| Some(chord.into()))
        );
        assert_eq!(
            Trigger::ALL.map(|trigger| dvorak(keys.get(trigger))),
            ["Ctrl+V", "Ctrl+Shift+V", "Ctrl+W"]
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
