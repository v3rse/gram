//! The shortcuts on the General page: a row per action with a key recorder, and the button
//! that applies changed shortcuts to the system.
//!
//! The recorder only sees keys that reach this window. A shortcut the desktop already holds,
//! gram's own included, is taken before the window hears it.

use gram_core::{Chord, Hotkeys, Trigger};
use rune::{El, Key, KeyEvent, Tx, col, row, text};

use super::{
    DESCRIPTION, KeyInfo, Model, Palette, SettingsChange, SetupAction, button, primary_button,
    setting_row,
};

/// What a key press means to the recorder.
enum Pressed {
    Cancel,
    /// Not a shortcut: a modifier on its own, or a held key repeating.
    Ignore,
    Chord(Result<Chord, String>),
}

/// The name of the key that was pressed, without what Shift or Ctrl turned it into.
/// `base` is the character the key types with nothing held.
fn key_name(key: &Key, base: Option<char>) -> Option<String> {
    let character = |typed: char| match base.filter(char::is_ascii).unwrap_or(typed) {
        ' ' => "Space".to_owned(),
        character => character.to_string(),
    };
    Some(match key {
        Key::Text(typed) => character(typed.chars().next()?),
        Key::Command(typed) => character(*typed),
        Key::Function(number) => format!("F{number}"),
        Key::Enter => "Return".into(),
        Key::Backspace => "BackSpace".into(),
        Key::Delete => "Delete".into(),
        Key::Insert => "Insert".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "PageUp".into(),
        Key::PageDown => "PageDown".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Tab => "Tab".into(),
        Key::Escape => "Escape".into(),
        Key::PrintScreen => "Print".into(),
        _ => return None,
    })
}

fn pressed(
    event: &KeyEvent,
    base: Option<char>,
    mac_key: Option<rune::PhysicalKeyCode>,
) -> Pressed {
    let mods = event.mods;
    // Off macOS `cmd` repeats Ctrl; on macOS it is the Command key, reported as `logo` too.
    let super_key = mods.logo;
    let ctrl = mods.ctrl || (mods.cmd && !mods.logo);
    let held = super_key || ctrl || mods.alt || mods.shift;
    if matches!(event.key, Key::Modifier { .. }) {
        return Pressed::Ignore;
    }
    if event.key == Key::Escape && !held {
        return Pressed::Cancel;
    }
    // Carbon registers physical keys. Save the same position even when the
    // current layout types a different letter or punctuation mark there.
    let key = match mac_key {
        Some(code) => rune::Shortcut::from_physical_key(code, rune::Mods::default())
            .ok()
            .map(|shortcut| match code {
                rune::PhysicalKeyCode::Quote => "'".into(),
                rune::PhysicalKeyCode::Backquote => "`".into(),
                _ => shortcut.to_string(),
            }),
        None => key_name(&event.key, base),
    };
    let Some(key) = key else {
        return Pressed::Chord(Err("gram cannot bind that key".into()));
    };
    let mut written = String::new();
    for (on, name) in [
        (super_key, "Super+"),
        (ctrl, "Ctrl+"),
        (mods.alt, "Alt+"),
        (mods.shift, "Shift+"),
    ] {
        if on {
            written.push_str(name);
        }
    }
    written.push_str(&key);
    Pressed::Chord(Chord::parse(&written).map_err(|error| error.to_string()))
}

impl Model {
    fn toggle_recording(&mut self, trigger: Trigger) {
        self.list_error = None;
        self.recording = (self.recording != Some(trigger)).then_some(trigger);
    }

    /// A key press on the recorder for `trigger`. Returns whether the recorder took it.
    fn record(&mut self, trigger: Trigger, event: &KeyEvent, tx: &Tx) -> bool {
        if self.recording != Some(trigger) {
            return false;
        }
        if tx.key_repeat() {
            return true;
        }
        // Plain Tab leaves the recorder, so the keyboard can always get out.
        let mods = event.mods;
        if event.key == Key::Tab && !(mods.ctrl || mods.cmd || mods.alt || mods.logo) {
            self.recording = None;
            return false;
        }
        let mac_key = if cfg!(target_os = "macos") {
            tx.physical_key()
        } else {
            None
        };
        match pressed(event, tx.key_base(), mac_key) {
            Pressed::Ignore => {}
            Pressed::Cancel => {
                self.recording = None;
                self.list_error = None;
            }
            Pressed::Chord(Ok(chord)) => self.rebind(trigger, chord),
            Pressed::Chord(Err(error)) => self.list_error = Some(sentence(&error)),
        }
        true
    }

    /// Save a recorded shortcut. A chord gram will not bind keeps the recorder waiting.
    fn rebind(&mut self, trigger: Trigger, chord: Chord) {
        let Some(policy) = self.info.hotkey_policy else {
            return;
        };
        if let Err(error) =
            crate::platform::check_shortcut(policy, &chord, &crate::platform::format_chord(&chord))
        {
            self.list_error = Some(crate::platform::format_chord_error(&chord, error));
            return;
        }
        let before = policy.resolve(&self.info.config.hotkeys);
        let mut hotkeys = before.clone();
        hotkeys.set(trigger, chord.clone());
        if let Err(error) = policy.validate(&hotkeys) {
            self.list_error = Some(format!("{error}."));
            return;
        }
        self.list_error = None;
        self.recording = None;
        if hotkeys != before {
            self.change(SettingsChange::Hotkey(trigger, chord));
        }
    }

    fn reset_hotkeys(&mut self) {
        self.list_error = None;
        self.recording = None;
        self.change(SettingsChange::ResetHotkeys);
    }

    fn apply_hotkeys(&mut self) {
        self.info.hotkeys_error = None;
        if let Some(hotkeys) = self.info.hotkeys() {
            self.setup_action(SetupAction::ApplyHotkeys(hotkeys));
        }
    }
}

fn sentence(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), characters.as_str()),
        None => String::new(),
    }
}

/// Whether the system's bind for this action is the configured shortcut.
fn is_live(key: &KeyInfo, hotkeys: &Hotkeys) -> bool {
    key.label.as_deref().is_some_and(|label| {
        Chord::parse(label).is_ok_and(|live| live == *hotkeys.get(key.trigger))
    })
}

fn status(model: &Model, hotkeys: &Hotkeys, trigger: Trigger, key: Option<&KeyInfo>) -> String {
    if model.recording == Some(trigger) {
        return model
            .list_error
            .clone()
            .unwrap_or_else(|| crate::platform::HOTKEY_RECORDING_PROMPT.into());
    }
    if let Some((_, label)) = model
        .release_errors
        .iter()
        .find(|(action, _)| *action == trigger)
    {
        return format!(
            "macOS couldn’t release “{label}”. Retrying. Quit gram to free the shortcut."
        );
    }
    binding_status(hotkeys, key)
}

pub(super) fn binding_status(hotkeys: &Hotkeys, key: Option<&KeyInfo>) -> String {
    match key {
        Some(key) if key.unreadable => "Cannot check: your system did not answer.".into(),
        Some(key) if is_live(key, hotkeys) => "Active on your system.".into(),
        Some(KeyInfo {
            label: Some(live), ..
        }) => format!(
            "Your system still has {} bound.",
            crate::platform::format_key_hint(live)
        ),
        _ => "Not set up on your system.".into(),
    }
}

fn key_row(model: &Model, p: Palette, hotkeys: &Hotkeys, trigger: Trigger) -> El {
    let name = trigger.name();
    let key = model.info.keys.iter().find(|key| key.trigger == trigger);
    let recording = model.recording == Some(trigger);
    let shown = if recording {
        "Press keys…".to_owned()
    } else {
        crate::platform::format_chord(hotkeys.get(trigger))
    };
    let record = button(
        p,
        format!("record-{name}"),
        if recording { "Cancel" } else { "Change" },
        move |model: &mut Model, _| model.toggle_recording(trigger),
    )
    .on_key(move |model: &mut Model, event: &KeyEvent, tx: &mut Tx| {
        model.record(trigger, event, tx)
    });
    let mut control = row()
        .gap(12.0)
        .items_center()
        .child(super::keycap(
            p,
            format!("key-label-{name}"),
            shown,
            recording,
        ))
        .child(record);
    if let Some(line) = key.and_then(|key| key.bind_line.clone()) {
        control = control.child(button(
            p,
            format!("copy-{name}"),
            "Copy bind line",
            move |_: &mut Model, tx: &mut Tx| tx.copy(line.clone()),
        ));
    }
    setting_row(
        p,
        &format!("key-{name}"),
        &format!("{name} shortcut"),
        &status(model, hotkeys, trigger, key),
        control,
    )
}

fn note(key: &str, content: String, color: rune::Color) -> El {
    text(content)
        .key(key.to_owned())
        .font(DESCRIPTION)
        .color(color)
        .wrap_anywhere()
}

/// The shortcut rows, then whatever the user can do about them.
pub(super) fn rows(model: &Model, p: Palette) -> Vec<El> {
    let (Some(policy), Some(hotkeys)) = (model.info.hotkey_policy, model.info.hotkeys()) else {
        return Vec::new();
    };
    let hotkeys = &hotkeys;
    let mut rows: Vec<El> = Trigger::ALL
        .into_iter()
        .map(|trigger| key_row(model, p, hotkeys, trigger))
        .collect();
    let unreadable = model.info.keys.iter().any(|key| key.unreadable);
    // What cannot be read is not known to need applying.
    let pending = !unreadable && model.info.keys.iter().any(|key| !is_live(key, hotkeys));
    let custom = *hotkeys != policy.defaults();
    if !unreadable && !pending && !custom {
        return rows;
    }
    let mut footer = col().key("hotkeys-footer").py(10.0).gap(8.0);
    if unreadable {
        footer = footer.child(note(
            "hotkeys-unreadable",
            crate::platform::HOTKEYS_UNREADABLE.into(),
            p.danger,
        ));
    }
    if pending {
        footer = footer.child(note(
            "hotkeys-pending",
            crate::platform::HOTKEYS_PENDING.into(),
            p.warning,
        ));
    }
    if pending && let Some(error) = &model.info.hotkeys_error {
        footer = footer.child(note("hotkeys-error", error.clone(), p.danger));
    }
    let mut actions = row().gap(8.0).items_center();
    if pending && !cfg!(target_os = "macos") {
        actions = actions.child(primary_button(
            p,
            "apply-hotkeys".into(),
            crate::platform::APPLY_HOTKEYS_LABEL,
            |model: &mut Model, _| model.apply_hotkeys(),
        ));
    }
    if custom {
        actions = actions.child(button(
            p,
            "reset-hotkeys".into(),
            "Restore default shortcuts",
            |model: &mut Model, _| model.reset_hotkeys(),
        ));
    }
    rows.push(footer.child(actions));
    rows
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rune::{Mods, Runtime};

    use gram_core::HotkeyOverrides;

    use super::super::tests::{POLICY, click, model, page_text, recording, runtime};
    use super::*;

    fn press(rt: &mut Runtime<Model>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(1.0 / 60.0);
    }

    fn ctrl_alt() -> Mods {
        Mods {
            ctrl: true,
            cmd: true,
            alt: true,
            ..Mods::default()
        }
    }

    fn super_shift() -> Mods {
        Mods {
            logo: true,
            shift: true,
            ..Mods::default()
        }
    }

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn dvorak_records_the_physical_period_key_on_mac() {
        let event = KeyEvent {
            key: Key::Text("v".into()),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        };
        for (physical, expected) in [
            (Some(rune::PhysicalKeyCode::Period), "Ctrl+."),
            (None, "Ctrl+V"),
        ] {
            let Pressed::Chord(Ok(recorded)) = pressed(&event, Some('v'), physical) else {
                panic!("expected a shortcut");
            };
            assert_eq!(recorded, chord(expected));
        }
    }

    #[test]
    fn a_recorded_shortcut_is_saved_for_that_action() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);

        click(&mut rt, "record-Fix");
        assert_eq!(rt.state.recording, Some(Trigger::Fix));
        press(&mut rt, Key::Command('g'), ctrl_alt());

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::Hotkey(Trigger::Fix, chord("Ctrl+Alt+G"))]
        );
        assert_eq!(rt.state.recording, None);
        assert_eq!(
            rt.state.info.config.hotkeys.get(Trigger::Fix),
            Some(&chord("Ctrl+Alt+G"))
        );
    }

    #[test]
    fn super_and_punctuation_record_as_pressed() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);

        click(&mut rt, "record-Rewrite");
        press(&mut rt, Key::Text(",".into()), super_shift());

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::Hotkey(
                Trigger::Rewrite,
                chord("Super+Shift+,")
            )]
        );
    }

    #[test]
    fn a_key_that_cannot_be_bound_says_why_and_keeps_waiting() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "record-Fix");

        let needs_modifier = if cfg!(target_os = "macos") {
            "A: hold Cmd, Ctrl or Option with the key."
        } else {
            "A: hold Super, Ctrl or Alt with the key."
        };
        for (key, mods, why) in [
            (Key::Text("a".into()), Mods::default(), needs_modifier),
            (
                Key::Command('c'),
                Mods {
                    ctrl: true,
                    cmd: true,
                    ..Mods::default()
                },
                "Ctrl+C: that shortcut is reserved for copying.",
            ),
            (
                Key::Text(".".into()),
                super_shift(),
                "Fix and Review cannot share a shortcut.",
            ),
        ] {
            press(&mut rt, key, mods);
            assert!(page_text(&rt).contains(why), "{why}: {}", page_text(&rt));
            assert_eq!(rt.state.recording, Some(Trigger::Fix));
        }
        assert!(saved.lock().unwrap().is_empty());

        press(&mut rt, Key::Escape, Mods::default());
        assert_eq!(rt.state.recording, None);
        assert!(!page_text(&rt).contains("cannot share"));
    }

    #[test]
    fn keys_do_nothing_until_the_user_asks_to_change_a_shortcut() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);

        press(&mut rt, Key::Command('g'), ctrl_alt());

        assert!(saved.lock().unwrap().is_empty());
    }

    #[test]
    fn a_changed_shortcut_waits_for_apply_which_sends_the_set_on_screen() {
        let (mut model, _) = recording(model(None));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let sink = actions.clone();
        model.on_setup = Some(Arc::new(move |action| sink.lock().unwrap().push(action)));
        let mut rt = runtime(model);
        assert!(
            rt.find("apply-hotkeys").is_none(),
            "the system already has these"
        );

        click(&mut rt, "record-Fix");
        press(&mut rt, Key::Command('g'), ctrl_alt());
        assert!(rt.find("hotkeys-pending").is_some());
        let expected_live = if cfg!(target_os = "macos") {
            "Your system still has Cmd+. bound."
        } else {
            "Your system still has Super+. bound."
        };
        assert!(page_text(&rt).contains(expected_live));
        assert!(
            actions.lock().unwrap().is_empty(),
            "nothing applies by itself"
        );

        if cfg!(target_os = "macos") {
            assert!(rt.find("apply-hotkeys").is_none());
            assert!(page_text(&rt).contains("Restart gram"));
            return;
        }
        click(&mut rt, "apply-hotkeys");

        let mut expected = POLICY.defaults();
        expected.set(Trigger::Fix, chord("Ctrl+Alt+G"));
        assert_eq!(
            actions.lock().unwrap().as_slice(),
            [SetupAction::ApplyHotkeys(expected)]
        );
    }

    #[test]
    fn a_system_that_cannot_be_asked_shows_an_error_not_a_missing_shortcut() {
        let mut model = model(None);
        for key in &mut model.info.keys {
            key.label = None;
            key.unreadable = true;
        }

        let rt = runtime(model);

        assert!(rt.find("hotkeys-unreadable").is_some());
        assert!(rt.find("apply-hotkeys").is_none());
        let text = page_text(&rt);
        assert!(text.contains("Cannot check"), "{text}");
        assert!(!text.contains("Not set up"), "{text}");
    }

    #[test]
    fn a_bind_gram_cannot_name_is_shown_as_the_system_reports_it() {
        let mut model = model(None);
        model.info.keys[0].label = Some("Super+Code:60".into());

        let text = page_text(&runtime(model));

        assert!(text.contains("still has Super+Code:60 bound"), "{text}");
        assert!(!text.contains("Not set up"), "{text}");
    }

    #[test]
    fn failed_release_warns_only_on_the_affected_shortcut_until_recovery() {
        let mut model = model(None);
        model.info.keys[0].label = None;
        model.release_errors.push((Trigger::Fix, "Cmd+.".into()));
        let keys = POLICY.defaults();
        let fix_status =
            |model: &Model| status(model, &keys, Trigger::Fix, model.info.keys.first());
        assert!(fix_status(&model).contains("couldn’t release “Cmd+.”"));
        assert_eq!(
            status(&model, &keys, Trigger::Review, model.info.keys.get(1)),
            "Active on your system."
        );
        model.release_errors.clear();
        assert_eq!(fix_status(&model), "Not set up on your system.");
    }

    #[test]
    fn a_failed_apply_shows_its_reason() {
        let mut model = model(None);
        model.info.keys[0].label = None;
        model.info.hotkeys_error = Some("Super+W is already bound to close window.".into());

        let rt = runtime(model);

        assert!(rt.find("hotkeys-error").is_some());
    }

    #[test]
    fn custom_shortcuts_can_be_restored_to_the_defaults() {
        assert!(runtime(model(None)).find("reset-hotkeys").is_none());
        let mut custom = model(None);
        custom
            .info
            .config
            .hotkeys
            .set(Trigger::Fix, chord("Ctrl+Alt+G"));
        let (model, saved) = recording(custom);
        let mut rt = runtime(model);

        click(&mut rt, "reset-hotkeys");

        assert_eq!(*saved.lock().unwrap(), [SettingsChange::ResetHotkeys]);
        assert_eq!(rt.state.info.config.hotkeys, HotkeyOverrides::default());
    }

    #[test]
    fn setup_says_why_an_edited_key_file_blocks_the_step_before_any_click() {
        let mut model = model(None);
        model.page = super::super::Page::Help;
        let refusal = "hypr/gram.lua has edits gram did not make.";
        model.info.setup.steps = vec![gram_core::StepReport {
            id: "keys".into(),
            title: "Keys".into(),
            needs_app_restart: false,
            applied_fix: false,
            state: gram_core::setup::StepState::Manual {
                guidance: refusal.into(),
            },
        }];

        let rt = runtime(model);

        assert!(rt.find("fix-keys").is_none());
        let text = page_text(&rt);
        assert!(text.contains(refusal), "{text}");
        assert!(!text.contains("Click Fix"), "{text}");
        assert!(!text.contains("Add these lines"), "{text}");
    }

    #[test]
    fn setup_names_the_configured_shortcuts() {
        let mut model = model(None);
        model.page = super::super::Page::Help;
        model
            .info
            .config
            .hotkeys
            .set(Trigger::Fix, chord("Ctrl+Alt+G"));
        model.info.setup.steps = vec![gram_core::StepReport {
            id: "try-it".into(),
            title: "Try it".into(),
            needs_app_restart: false,
            applied_fix: false,
            state: gram_core::setup::StepState::Ready { warning: None },
        }];

        let text = page_text(&runtime(model));

        let expected = if cfg!(target_os = "macos") {
            "press Ctrl+Option+G to fix"
        } else {
            "press Ctrl+Alt+G to fix"
        };
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("Super+."), "{text}");
    }
}
