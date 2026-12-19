//! An editable preview of the saved assistance mode. Only the local Practice callback sees
//! the text. A hint holds the proposed edit until the user applies it.

use gram_core::{PRACTICE_TEXT, Pause, PracticePhase, PracticeState, TextFix};
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

use super::{DESCRIPTION, ITEM_TITLE, Model, Page, Palette, button, onboarding, primary_button};

pub(super) struct Practice {
    input: TextEdit,
    state: PracticeState,
    suggestion: Option<TextFix>,
    /// Time of the last edit or the first frame in Quiet hints.
    waiting_since: Option<f64>,
    mode: Option<Pause>,
    window_focused: bool,
}

impl Default for Practice {
    fn default() -> Self {
        Self {
            input: TextEdit::new(PRACTICE_TEXT),
            state: PracticeState::new(),
            suggestion: None,
            waiting_since: None,
            mode: None,
            window_focused: true,
        }
    }
}

impl Model {
    pub(crate) fn writing_window_focus(&mut self, focused: bool, tx: &mut Tx) {
        self.writing_practice.window_focused = focused;
        tx.wake_after(std::time::Duration::ZERO);
    }

    pub(super) fn poll_writing_practice(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mode = (self.writing_practice.window_focused
            && self.page == Page::Writing
            && !self.in_onboarding()
            && !super::search::active(self)
            && self.info.config.always_on)
            .then_some(self.info.config.pause);
        let practice = &mut self.writing_practice;
        let mode_changed = practice.mode != mode;
        if mode_changed {
            practice.mode = mode;
            practice.suggestion = None;
            if !matches!(practice.state.phase, PracticePhase::Fixed { .. }) {
                practice.state.phase = PracticePhase::Ready;
            }
            practice.waiting_since = Some(now);
        }
        let (Some(pause), Some(since)) = (mode, practice.waiting_since) else {
            return mode_changed;
        };
        if !matches!(practice.state.phase, PracticePhase::Ready) {
            return mode_changed;
        }
        let due = since + pause.duration().as_secs_f64();
        if now < due {
            tx.wake_at(due);
            return mode_changed;
        }
        self.check_writing_practice();
        true
    }

    fn check_writing_practice(&mut self) {
        let practice = &mut self.writing_practice;
        practice.waiting_since = None;
        let result = match &self.on_practice {
            Some(run) => run(&practice.state.text),
            None => Err(gram_core::SurfaceError::Correction(
                gram_core::CorrectionError::Unavailable,
            )),
        };
        match result {
            Ok(Some(fix)) => practice.suggestion = Some(fix),
            outcome => practice.state.apply_fix(outcome),
        }
    }

    fn edit_writing_practice(&mut self, tx: &mut Tx) {
        let practice = &mut self.writing_practice;
        practice.state.edit(practice.input.text.clone());
        practice.state.phase = PracticePhase::Ready;
        practice.suggestion = None;
        practice.waiting_since = Some(tx.clock());
        if self.info.config.always_on {
            tx.wake_after(self.info.config.pause.duration());
        }
    }

    fn advance_writing_practice(&mut self, tx: &mut Tx) {
        let practice = &mut self.writing_practice;
        if let Some(fix) = practice.suggestion.take() {
            practice.state.apply_fix(Ok(Some(fix)));
            practice.input.replace_text(practice.state.text.clone());
        } else if !matches!(practice.state.phase, PracticePhase::Fixed { .. }) {
            self.check_writing_practice();
        }
        tx.focus("writing-practice-field", true);
    }

    fn undo_writing_practice(&mut self, tx: &mut Tx) {
        let practice = &mut self.writing_practice;
        if practice.state.undo() {
            practice.input.replace_text(practice.state.text.clone());
        }
        tx.focus("writing-practice-field", true);
    }

    fn reset_writing_practice(&mut self, tx: &mut Tx) {
        self.writing_practice.state.reset();
        self.writing_practice.input.replace_text(PRACTICE_TEXT);
        self.edit_writing_practice(tx);
        tx.focus("writing-practice-field", true);
    }

    /// The configured Fix shortcut, offered while gram's own window is the focused one.
    /// The practice field takes it locally and answers with the outcome the window shows,
    /// so the daemon never reads the field over the desktop. `None` refuses: another
    /// control has the focus, so a fresh press runs the desktop Fix on the field that
    /// has the focus now. A stale press is dropped before this runs.
    pub(super) fn shortcut_fix_writing_practice(&mut self, tx: &mut Tx) -> Option<(bool, String)> {
        let eligible = self.writing_practice.window_focused
            && self.page == Page::Writing
            && !self.in_onboarding()
            && !super::search::active(self)
            && tx.focused() == Some("writing-practice-field");
        if !eligible {
            return None;
        }
        self.fix_writing_practice(tx);
        let phase = &self.writing_practice.state.phase;
        let failed = matches!(phase, PracticePhase::Failed(_));
        let label = phase
            .status_label()
            .unwrap_or_else(|| "Nothing to fix".into());
        Some((!failed, label))
    }

    /// Apply the practice correction once: a hint already shown goes first, otherwise the
    /// text is checked before it is applied. One press of the configured Fix shortcut
    /// does what Enter does twice, and a field gram already fixed keeps its Undo.
    fn fix_writing_practice(&mut self, tx: &mut Tx) {
        let fixed = matches!(
            self.writing_practice.state.phase,
            PracticePhase::Fixed { .. }
        );
        if self.writing_practice.suggestion.is_none() && !fixed {
            self.check_writing_practice();
        }
        let practice = &mut self.writing_practice;
        if let Some(fix) = practice.suggestion.take() {
            practice.state.apply_fix(Ok(Some(fix)));
            practice.input.replace_text(practice.state.text.clone());
        }
        tx.focus("writing-practice-field", true);
    }
}

pub(super) fn view(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let practice = &model.writing_practice;
    let enter = crate::platform::ENTER_KEY_HINT;
    let field = text_input(&practice.input, ITEM_TITLE)
        .single_line()
        .key("writing-practice-field")
        .label("Writing practice text")
        .description(format!("Press {enter} to check or fix the text."))
        .color(p.text)
        .caret(p.accent_text, p.selected)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(p.input_bg)
        .border(1.0, p.border)
        .focus_ring(2.0, 1.0, p.accent_text)
        .on_edit(|model: &mut Model| &mut model.writing_practice.input)
        .on_input_change(Model::edit_writing_practice)
        .on_submit(Model::advance_writing_practice)
        .on_input_key(|model: &mut Model, event, tx| {
            if onboarding::is_undo_shortcut(event)
                && matches!(
                    model.writing_practice.state.phase,
                    PracticePhase::Fixed { .. }
                )
            {
                model.undo_writing_practice(tx);
                return true;
            }
            false
        });
    Some(
        col().pt(12.0).child(
            col()
                .key("writing-practice")
                .gap(9.0)
                .padding(12.0)
                .radius(10.0)
                .fill(p.surface)
                .border(1.0, p.border)
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(onboarding::orb_box(20.0, crate::OrbKind::Steady, true))
                        .child(
                            text(title)
                                .role("heading")
                                .level(2)
                                .font(ITEM_TITLE)
                                .color(p.text),
                        ),
                )
                .child(
                    text(format!("Practice stays on this computer. In the field, press {enter} to check or fix."))
                        .font(DESCRIPTION)
                        .color(p.muted)
                        .wrap(),
                )
                .child(field)
                .child(actions(model, p)),
        ),
    )
}

fn actions(model: &Model, p: Palette) -> El {
    let practice = &model.writing_practice;
    let fixed = matches!(practice.state.phase, PracticePhase::Fixed { .. });
    let pill = practice.suggestion.is_some() || fixed;
    let label = if let Some(fix) = &practice.suggestion {
        format!("{} to fix", fix.changes.len())
    } else {
        practice.state.phase.status_label().unwrap_or_else(|| {
            if model.info.config.always_on {
                "A hint appears after you pause.".into()
            } else {
                "Quiet until you ask.".into()
            }
        })
    };
    let status = row()
        .key("writing-practice-status")
        .items_center()
        .gap(8.0)
        .h(28.0)
        .px(if pill { 10.0 } else { 0.0 })
        .radius(14.0)
        .fill(if pill {
            p.selected
        } else {
            rune::Color::TRANSPARENT
        })
        .children(pill.then(|| el().size(6.0, 6.0).radius(3.0).fill(p.accent).a11y_hidden()))
        .child(
            text(label)
                .role("status")
                .font(DESCRIPTION)
                .color(if pill { p.accent_text } else { p.muted })
                .wrap(),
        );
    let action = if fixed {
        let label = format!("Undo ({})", crate::platform::UNDO_KEY_HINT);
        Some(button(
            p,
            "writing-practice-undo".into(),
            &label,
            Model::undo_writing_practice,
        ))
    } else if practice.suggestion.is_some() || !model.info.config.always_on {
        let label = if practice.suggestion.is_some() {
            "Fix"
        } else {
            "Check now"
        };
        Some(primary_button(
            p,
            "writing-practice-action".into(),
            label,
            Model::advance_writing_practice,
        ))
    } else {
        None
    };
    row()
        .gap(8.0)
        .items_center()
        .child(status)
        .child(el().grow(1.0))
        .children(action)
        .child(button(
            p,
            "writing-practice-reset".into(),
            "Reset",
            Model::reset_writing_practice,
        ))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gram_core::{CorrectionEngine, PRACTICE_FIXED};
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use super::*;
    use crate::settings::{
        MIN_SIZE, RewriteChoice,
        tests::{model, page_text},
    };

    fn frame(rt: &mut Runtime<Model>, seconds: f64) {
        for _ in 0..(seconds * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    fn key(rt: &mut Runtime<Model>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        frame(rt, 0.05);
    }

    fn undo(rt: &mut Runtime<Model>) {
        key(
            rt,
            Key::Command('z'),
            Mods {
                ctrl: !cfg!(target_os = "macos"),
                cmd: cfg!(target_os = "macos"),
                ..Mods::default()
            },
        );
    }

    #[test]
    fn the_configured_fix_shortcut_fixes_the_practice_locally() {
        let mut state = model(None);
        state.page = Page::Writing;
        // A remote Provider is selected: the shortcut still checks only on this computer.
        state.info.config.correction_engine = CorrectionEngine::Provider;
        state.info.rewrite.provider = RewriteChoice::OpenAi;
        let calls = Arc::new(Mutex::new(Vec::new()));
        state.on_practice = Some(Arc::new({
            let calls = Arc::clone(&calls);
            move |text| {
                calls.lock().unwrap().push(text.to_owned());
                super::super::offline_practice_edits(text)
            }
        }));
        let mut rt = Runtime::new(state, super::super::view, MIN_SIZE, Env::new(false, 1.0));
        rt.poll = Some(Model::poll_writing_practice);
        rt.update(|_, tx| tx.focus_when_shown("writing-practice-field", true));
        frame(&mut rt, 0.3);

        // Another control's focus refuses the press, so the desktop Fix runs instead.
        rt.update(|_, tx| tx.focus("writing-practice-reset", true));
        frame(&mut rt, 0.1);
        rt.update(|model, tx| assert_eq!(model.shortcut_fix_writing_practice(tx), None));
        assert!(calls.lock().unwrap().is_empty());

        // Only when asked: one press checks and applies, where Enter takes two.
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        rt.update(|model, tx| {
            assert_eq!(
                model.shortcut_fix_writing_practice(tx),
                Some((true, "2 fixed".into()))
            );
        });
        frame(&mut rt, 0.1);
        assert_eq!(rt.state.writing_practice.input.text, PRACTICE_FIXED);
        assert_eq!(calls.lock().unwrap().as_slice(), [PRACTICE_TEXT]);

        // A repeat press on the fixed field keeps its Undo instead of checking again.
        rt.update(|model, tx| {
            assert_eq!(
                model.shortcut_fix_writing_practice(tx),
                Some((true, "2 fixed".into()))
            );
        });
        assert_eq!(calls.lock().unwrap().len(), 1);
        undo(&mut rt);
        assert_eq!(rt.state.writing_practice.input.text, PRACTICE_TEXT);
        assert!(page_text(&rt).contains("Original restored."));

        // Quiet hints: the press applies the shown hint without checking again.
        rt.update(|model, _| {
            model.info.config.always_on = true;
            model.info.config.pause = Pause::Ms1200;
        });
        frame(&mut rt, 0.3);
        rt.paste(" now");
        frame(&mut rt, 1.4);
        assert!(page_text(&rt).contains("2 to fix"));
        rt.update(|model, tx| {
            assert_eq!(
                model.shortcut_fix_writing_practice(tx),
                Some((true, "2 fixed".into()))
            );
        });
        assert_eq!(
            calls.lock().unwrap().len(),
            2,
            "the hint was applied as shown"
        );
        assert!(rt.state.writing_practice.input.text.contains("running"));

        // An unfocused window refuses the press for the desktop Fix.
        rt.update(|model, tx| model.writing_window_focus(false, tx));
        rt.update(|model, tx| assert_eq!(model.shortcut_fix_writing_practice(tx), None));
        rt.update(|model, tx| model.writing_window_focus(true, tx));

        // So does the guided setup, whose own practice field uses the desktop path.
        rt.update(|model, _| {
            model.onboarding = gram_core::OnboardingFlow::new(true, false);
            model.go_to(Page::Help);
        });
        rt.update(|model, tx| assert_eq!(model.shortcut_fix_writing_practice(tx), None));
        rt.update(|model, _| {
            model.onboarding = gram_core::OnboardingFlow::new(false, true);
            model.go_to(Page::Writing);
        });

        // And so does an active search, which keeps its own privacy rules.
        rt.update(|_, tx| tx.focus("settings-search", true));
        frame(&mut rt, 0.1);
        rt.paste("hotkey");
        frame(&mut rt, 0.1);
        rt.update(|model, tx| assert_eq!(model.shortcut_fix_writing_practice(tx), None));
        assert_eq!(
            calls.lock().unwrap().len(),
            2,
            "no refused press checked the text"
        );
        // The configured remote engine was never consulted: the press stayed local.
        assert_eq!(
            rt.state.info.config.correction_engine,
            CorrectionEngine::Provider
        );
        assert_eq!(rt.state.info.rewrite.provider, RewriteChoice::OpenAi);
    }

    #[test]
    fn the_practice_shortcut_answers_a_local_correction_failure() {
        let mut state = model(None);
        state.page = Page::Writing;
        let mut rt = Runtime::new(state, super::super::view, MIN_SIZE, Env::new(false, 1.0));
        rt.update(|_, tx| tx.focus_when_shown("writing-practice-field", true));
        frame(&mut rt, 0.3);
        // No practice callback is installed: the press reports the local failure itself.
        rt.update(|model, tx| {
            assert_eq!(
                model.shortcut_fix_writing_practice(tx),
                Some((false, "Correction engine unavailable".into()))
            );
        });
        frame(&mut rt, 0.1);
        assert!(page_text(&rt).contains("Correction engine unavailable"));
    }

    #[test]
    fn writing_practice_checks_locally_with_a_remote_provider_configured() {
        let mut state = model(None);
        state.page = Page::Writing;
        state.info.config.correction_engine = CorrectionEngine::Provider;
        state.info.rewrite.provider = RewriteChoice::OpenAi;
        let inputs = Arc::new(Mutex::new(Vec::new()));
        state.on_practice = Some(Arc::new({
            let inputs = Arc::clone(&inputs);
            move |text| {
                inputs.lock().unwrap().push(text.to_owned());
                super::super::offline_practice_edits(text)
            }
        }));
        let settings = Arc::new(Mutex::new(Vec::new()));
        state.on_change = Some(Arc::new({
            let settings = Arc::clone(&settings);
            move |change| {
                settings.lock().unwrap().push(change);
                Ok(super::super::SettingsSave::Applied)
            }
        }));
        let mut rt = Runtime::new(state, super::super::view, MIN_SIZE, Env::new(false, 1.0));
        rt.poll = Some(Model::poll_writing_practice);
        rt.update(|_, tx| tx.focus_when_shown("writing-practice-field", true));
        frame(&mut rt, 1.3);
        assert!(page_text(&rt).contains("Quiet until you ask."));
        assert!(page_text(&rt).contains("Corrections send text to OpenAI."));
        assert!(inputs.lock().unwrap().is_empty());

        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(rt.state.writing_practice.input.text, PRACTICE_TEXT);
        assert!(page_text(&rt).contains("2 to fix"));
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(rt.state.writing_practice.input.text, PRACTICE_FIXED);
        assert!(page_text(&rt).contains("2 fixed"));
        key(
            &mut rt,
            Key::Command('z'),
            Mods {
                ctrl: !cfg!(target_os = "macos"),
                cmd: cfg!(target_os = "macos"),
                ..Mods::default()
            },
        );
        assert_eq!(rt.state.writing_practice.input.text, PRACTICE_TEXT);
        assert!(page_text(&rt).contains("Original restored."));
        assert_eq!(inputs.lock().unwrap().as_slice(), [PRACTICE_TEXT]);

        rt.update(|model, _| {
            model.info.config.always_on = true;
            model.info.config.pause = Pause::Ms1200;
        });
        frame(&mut rt, 0.3);
        rt.paste(" test");
        frame(&mut rt, 0.8);
        assert_eq!(inputs.lock().unwrap().len(), 1);
        rt.paste(" again");
        frame(&mut rt, 0.8);
        assert_eq!(inputs.lock().unwrap().len(), 1);
        frame(&mut rt, 0.5);
        assert_eq!(inputs.lock().unwrap().len(), 2);
        assert!(page_text(&rt).contains("2 to fix"));
        let typed = rt.state.writing_practice.input.text.clone();
        assert!(typed.contains("teh"));
        assert!(typed.contains("again"));

        // An edit invalidates the shown suggestion before the user can apply it.
        rt.paste(" fresh");
        frame(&mut rt, 0.05);
        assert!(rt.state.writing_practice.suggestion.is_none());
        rt.update(|_, tx| tx.focus_when_shown("settings-search", true));
        frame(&mut rt, 0.05);
        rt.paste("private query");
        frame(&mut rt, 1.4);
        assert_eq!(inputs.lock().unwrap().len(), 2);
        assert!(page_text(&rt).contains("No matching settings."));
        assert!(settings.lock().unwrap().is_empty());
        assert_eq!(
            rt.state.info.config.correction_engine,
            CorrectionEngine::Provider
        );
        assert_eq!(rt.state.info.rewrite.provider, RewriteChoice::OpenAi);
        assert_eq!(rt.state.onboarding.practice().text, PRACTICE_TEXT);
    }
}
