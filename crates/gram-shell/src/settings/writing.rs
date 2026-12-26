//! An editable preview of the saved assistance mode. Only the local Practice callbacks see
//! the text. A hint holds the proposed edit until the user applies it. With live spelling
//! on, `gram_core::LiveSpelling` offers one fix for each finished word.

use gram_core::{PRACTICE_TEXT, Pause, PracticePhase, PracticeState, TextFix};
use rune::{El, Key, Mods, TextEdit, Tx, col, el, row, text, text_input};

use super::{
    DESCRIPTION, ITEM_TITLE, Model, Page, Palette, SettingsChange, button, onboarding,
    primary_button,
};

pub(super) struct Practice {
    pub(super) input: TextEdit,
    state: PracticeState,
    suggestion: Option<TextFix>,
    /// Time of the last edit or the first frame in Quiet hints.
    waiting_since: Option<f64>,
    mode: Option<Pause>,
    window_focused: bool,
    pub(super) live: gram_core::LiveSpelling,
    /// The live spelling setting the last poll saw.
    live_on: bool,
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
            live: gram_core::LiveSpelling::new(PRACTICE_TEXT),
            live_on: false,
        }
    }
}

impl Model {
    pub(crate) fn writing_window_focus(&mut self, focused: bool, tx: &mut Tx) {
        self.writing_practice.window_focused = focused;
        self.writing_practice.live.set_focused(focused);
        tx.wake_after(std::time::Duration::ZERO);
    }

    /// Bring live spelling in line with the saved setting: sync the Dictionary, and on a
    /// toggle start live state fresh and drop check results that live Keeps may have
    /// filtered. The Settings poll runs this before it answers a queued Fix shortcut, so
    /// a shortcut that arrives with the opt-out never applies a filtered result.
    /// Returns whether the setting changed.
    pub(super) fn apply_live_setting(&mut self, now: f64) -> bool {
        let live_on = self.info.config.live_spelling_practice;
        let practice = &mut self.writing_practice;
        // Undo's control, shortcut and write all judge Protected text with the current
        // Dictionary, which a config reload can change at any time.
        if live_on {
            practice.live.sync_dictionary(&self.info.config.dictionary);
        }
        // Turning live spelling off or on starts it fresh, so off behaves as before.
        let toggled = practice.live_on != live_on;
        if toggled {
            practice.live_on = live_on;
            practice.live.reset(practice.state.text.clone());
            // Once live spelling is off, a check result may have been filtered by live
            // Keeps, so drop it: a pending count, "Nothing to fix" and a failure alike.
            // Quiet hints checks again after the pause; Only when asked offers Check now.
            // An applied Fix keeps its Undo, and an Undo's own outcome stays.
            if !live_on {
                let stale_phase = matches!(
                    practice.state.phase,
                    PracticePhase::Ready | PracticePhase::NothingToFix | PracticePhase::Failed(_)
                );
                if practice.suggestion.take().is_some() || stale_phase {
                    practice.state.phase = PracticePhase::Ready;
                    practice.waiting_since = Some(now);
                }
            }
        }
        toggled
    }

    pub(super) fn poll_writing_practice(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mode = (self.writing_practice.window_focused
            && self.page == Page::Writing
            && !self.in_onboarding()
            && !super::search::active(self)
            && self.info.config.always_on)
            .then_some(self.info.config.pause);
        let toggled = self.apply_live_setting(now);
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
            return mode_changed || toggled;
        };
        if !matches!(practice.state.phase, PracticePhase::Ready) {
            return mode_changed || toggled;
        }
        // One suggestion at a time: an unanswered live offer holds the paused check for one
        // more pause. Then the check runs and replaces it; the word is not kept.
        let holds = if practice.live.offer().is_some() {
            2.0
        } else {
            1.0
        };
        let due = since + holds * pause.duration().as_secs_f64();
        if now < due {
            tx.wake_at(due);
            return mode_changed || toggled;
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
        // A word the writer kept, or a live fix the writer undid, stays as typed.
        let result = result.and_then(|fix| match fix {
            Some(fix) => practice.live.without_kept(fix),
            None => Ok(None),
        });
        practice.live.withdraw();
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
        // Follow every edit so kept words move with the text; ask only when opted in.
        let request = practice
            .live
            .edit_at(&practice.state.text, practice.input.focus);
        if let Some(request) = request.filter(|_| self.info.config.live_spelling_practice) {
            let result = match &self.on_practice_spelling {
                Some(spell) => spell(&request.text),
                None => Err(gram_core::SurfaceError::Correction(
                    gram_core::CorrectionError::Unavailable,
                )),
            };
            practice.live.answer(&request, result);
        }
    }

    fn live_offer_shown(&self) -> bool {
        self.info.config.live_spelling_practice && self.writing_practice.live.offer().is_some()
    }

    /// Write the live suggestion into the field. Only an explicit Accept, Enter or Fix
    /// shortcut gets here. A fresh local check of the current text must still propose the
    /// edit, and it must not touch Protected text. Returns whether it was written.
    fn accept_live(&mut self, tx: &mut Tx) -> bool {
        let practice = &mut self.writing_practice;
        practice.live.sync_dictionary(&self.info.config.dictionary);
        let fresh = match &self.on_practice_spelling {
            Some(spell) => spell(&practice.state.text),
            None => Err(gram_core::SurfaceError::Correction(
                gram_core::CorrectionError::Unavailable,
            )),
        };
        let written = practice
            .live
            .confirm(fresh)
            .then(|| practice.live.accept())
            .flatten();
        if let Some(text) = &written {
            practice.state.edit(text.clone());
            practice.state.phase = PracticePhase::Ready;
            practice.input.replace_text(text.clone());
            practice.suggestion = None;
            practice.waiting_since = Some(tx.clock());
            if self.info.config.always_on {
                tx.wake_after(self.info.config.pause.duration());
            }
        }
        tx.focus("writing-practice-field", true);
        written.is_some()
    }

    fn accept_live_spelling(&mut self, tx: &mut Tx) {
        self.accept_live(tx);
    }

    /// Ctrl+Z (Cmd+Z) in the practice field. Returns whether it undid something; otherwise
    /// the key goes on to the editor.
    pub(super) fn undo_key_writing_practice(&mut self, tx: &mut Tx) -> bool {
        if matches!(
            self.writing_practice.state.phase,
            PracticePhase::Fixed { .. }
        ) {
            self.undo_writing_practice(tx);
            return true;
        }
        self.info.config.live_spelling_practice && self.undo_live(tx)
    }

    fn keep_live_spelling(&mut self, tx: &mut Tx) {
        let practice = &mut self.writing_practice;
        if practice.live.keep() {
            practice.waiting_since = Some(tx.clock());
            if self.info.config.always_on {
                tx.wake_after(self.info.config.pause.duration());
            }
        }
        tx.focus("writing-practice-field", true);
    }

    fn undo_live_spelling(&mut self, tx: &mut Tx) {
        self.undo_live(tx);
    }

    /// Restore the word the last live Accept replaced. Returns whether it did.
    fn undo_live(&mut self, tx: &mut Tx) -> bool {
        let practice = &mut self.writing_practice;
        practice.live.sync_dictionary(&self.info.config.dictionary);
        let restored = practice.live.undo();
        let done = restored.is_some();
        if let Some(text) = restored {
            practice.state.edit(text.clone());
            practice.state.phase = PracticePhase::Ready;
            practice.input.replace_text(text);
            practice.suggestion = None;
            practice.waiting_since = Some(tx.clock());
            if self.info.config.always_on {
                tx.wake_after(self.info.config.pause.duration());
            }
        }
        tx.focus("writing-practice-field", true);
        done
    }

    /// Check now while a live offer is open: the offer is withdrawn, not kept, and the full
    /// check runs on the text as it stands.
    fn check_now_writing_practice(&mut self, tx: &mut Tx) {
        self.writing_practice.live.withdraw();
        self.writing_practice.suggestion = None;
        self.check_writing_practice();
        tx.focus("writing-practice-field", true);
    }

    fn advance_writing_practice(&mut self, tx: &mut Tx) {
        if self.live_offer_shown() {
            return self.accept_live_spelling(tx);
        }
        let practice = &mut self.writing_practice;
        if let Some(fix) = practice.suggestion.take() {
            practice.live.follow_fix(&fix);
            practice.state.apply_fix(Ok(Some(fix)));
            practice.input.replace_text(practice.state.text.clone());
        } else if !matches!(practice.state.phase, PracticePhase::Fixed { .. }) {
            self.check_writing_practice();
        }
        tx.focus("writing-practice-field", true);
    }

    fn undo_writing_practice(&mut self, tx: &mut Tx) {
        let practice = &mut self.writing_practice;
        if let PracticePhase::Fixed { undo, .. } = &practice.state.phase {
            practice.live.follow_undo(undo);
        }
        if practice.state.undo() {
            practice.input.replace_text(practice.state.text.clone());
        }
        practice.live.edit(&practice.state.text);
        tx.focus("writing-practice-field", true);
    }

    fn reset_writing_practice(&mut self, tx: &mut Tx) {
        self.writing_practice.state.reset();
        self.writing_practice.live.reset(PRACTICE_TEXT);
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
        if self.live_offer_shown() {
            // The reply leaves the window, so it names no practice words.
            let accepted = self.accept_live(tx);
            return Some((
                accepted,
                if accepted {
                    "1 fixed"
                } else {
                    "Nothing to fix"
                }
                .into(),
            ));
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
            practice.live.follow_fix(&fix);
            practice.state.apply_fix(Ok(Some(fix)));
            practice.input.replace_text(practice.state.text.clone());
        }
        tx.focus("writing-practice-field", true);
    }
}

pub(super) fn view(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let practice = &model.writing_practice;
    let enter = crate::platform::ENTER_KEY_HINT;
    let live_on = model.info.config.live_spelling_practice;
    let field_help = if live_on {
        format!(
            "Press {enter} to check or fix the text, or to accept a spelling suggestion. Press Esc to keep the word."
        )
    } else {
        format!("Press {enter} to check or fix the text.")
    };
    let field = text_input(&practice.input, ITEM_TITLE)
        .single_line()
        .key("writing-practice-field")
        .label("Writing practice text")
        .description(field_help)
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
            if event.key == Key::Escape && event.mods == Mods::default() && model.live_offer_shown()
            {
                model.keep_live_spelling(tx);
                return true;
            }
            onboarding::is_undo_shortcut(event) && model.undo_key_writing_practice(tx)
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
                .child(live_switch(model, p))
                .child(field)
                .child(actions(model, p)),
        ),
    )
}

/// The opt-in for live spelling. It covers this practice field only.
fn live_switch(model: &Model, p: Palette) -> El {
    let on = model.info.config.live_spelling_practice;
    row()
        .key("writing-live-spelling")
        .gap(12.0)
        .items_center()
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text("Live spelling").font(ITEM_TITLE).color(p.text))
                .child(
                    text("Experiment for this field only. After each word, suggests a spelling fix that you accept or keep. Other apps are not affected.")
                        .font(DESCRIPTION)
                        .color(p.muted)
                        .wrap(),
                ),
        )
        .child(super::switch(
            p,
            "writing-live-spelling",
            "Live spelling",
            on,
            SettingsChange::LiveSpellingPractice(!on),
        ))
}

/// The live suggestion, or the Undo for the last accepted one.
fn live_actions(model: &Model, p: Palette) -> Option<El> {
    let practice = &model.writing_practice;
    if !model.info.config.live_spelling_practice {
        return None;
    }
    let (label, controls): (String, Vec<El>) = if let Some(offer) = practice.live.offer() {
        (format!("{} → {}", offer.original, offer.replacement), {
            let mut controls = vec![
                primary_button(
                    p,
                    "writing-live-accept".into(),
                    "Accept",
                    Model::accept_live_spelling,
                ),
                button(
                    p,
                    "writing-live-keep".into(),
                    "Keep",
                    Model::keep_live_spelling,
                ),
            ];
            // The earlier fix stays undoable by pointer, as Ctrl+Z allows.
            if practice.live.undoable().is_some() {
                let undo = format!("Undo ({})", crate::platform::UNDO_KEY_HINT);
                controls.push(button(
                    p,
                    "writing-live-undo".into(),
                    &undo,
                    Model::undo_live_spelling,
                ));
            }
            if !model.info.config.always_on {
                controls.push(button(
                    p,
                    "writing-practice-check".into(),
                    "Check now",
                    Model::check_now_writing_practice,
                ));
            }
            controls
        })
    } else if practice.suggestion.is_none()
        && !matches!(practice.state.phase, PracticePhase::Fixed { .. })
        && let Some((original, replacement)) = practice.live.undoable()
    {
        let undo = format!("Undo ({})", crate::platform::UNDO_KEY_HINT);
        let mut controls = vec![button(
            p,
            "writing-live-undo".into(),
            &undo,
            Model::undo_live_spelling,
        )];
        if !model.info.config.always_on {
            controls.push(primary_button(
                p,
                "writing-practice-action".into(),
                "Check now",
                Model::advance_writing_practice,
            ));
        }
        // A check run since shows its own outcome beside the Undo.
        let label = practice
            .state
            .phase
            .status_label()
            .unwrap_or_else(|| format!("{original} → {replacement} accepted"));
        (label, controls)
    } else {
        return None;
    };
    Some(
        row()
            .gap(8.0)
            .items_center()
            .child(
                row()
                    .key("writing-practice-status")
                    .items_center()
                    .gap(8.0)
                    .h(28.0)
                    .px(10.0)
                    .radius(14.0)
                    .fill(p.selected)
                    .child(el().size(6.0, 6.0).radius(3.0).fill(p.accent).a11y_hidden())
                    .child(
                        text(label)
                            .role("status")
                            .font(DESCRIPTION)
                            .color(p.accent_text)
                            .wrap(),
                    ),
            )
            .child(el().grow(1.0))
            .children(controls)
            .child(button(
                p,
                "writing-practice-reset".into(),
                "Reset",
                Model::reset_writing_practice,
            )),
    )
}

fn actions(model: &Model, p: Palette) -> El {
    if let Some(live) = live_actions(model, p) {
        return live;
    }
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
    // A live fix stays undoable by pointer beside a pending count, as Ctrl+Z allows.
    let live_undo = (practice.suggestion.is_some()
        && model.info.config.live_spelling_practice
        && practice.live.undoable().is_some())
    .then(|| {
        let label = format!("Undo ({})", crate::platform::UNDO_KEY_HINT);
        button(
            p,
            "writing-live-undo".into(),
            &label,
            Model::undo_live_spelling,
        )
    });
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
        .children(live_undo)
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
    use rune::{Env, KeyEvent, Runtime};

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

    type Recorded<T> = Arc<Mutex<Vec<T>>>;

    /// A Practice model with a recording local spelling engine and a recording save.
    fn live_rig(live: bool) -> (Runtime<Model>, Recorded<String>, Recorded<SettingsChange>) {
        let mut state = model(None);
        state.page = Page::Writing;
        state.info.config.live_spelling_practice = live;
        // A remote Provider is selected: live spelling still checks only on this computer.
        state.info.config.correction_engine = CorrectionEngine::Provider;
        state.info.rewrite.provider = RewriteChoice::OpenAi;
        state.on_practice = Some(Arc::new(super::super::offline_practice_edits));
        let spelled = Arc::new(Mutex::new(Vec::new()));
        state.on_practice_spelling = Some(Arc::new({
            let spelled = Arc::clone(&spelled);
            move |text| {
                spelled.lock().unwrap().push(text.to_owned());
                super::super::offline_practice_spelling(text)
            }
        }));
        let saved = Arc::new(Mutex::new(Vec::new()));
        state.on_change = Some(Arc::new({
            let saved = Arc::clone(&saved);
            move |change| {
                saved.lock().unwrap().push(change);
                Ok(super::super::SettingsSave::Applied)
            }
        }));
        let mut rt = Runtime::new(state, super::super::view, MIN_SIZE, Env::new(false, 1.0));
        rt.poll = Some(Model::poll_writing_practice);
        rt.update(|_, tx| tx.focus_when_shown("writing-practice-field", true));
        frame(&mut rt, 0.3);
        (rt, spelled, saved)
    }

    fn type_chars(rt: &mut Runtime<Model>, typed: &str) {
        for ch in typed.chars() {
            rt.paste(ch.encode_utf8(&mut [0; 4]));
            frame(rt, 0.02);
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn spelling_in_other_apps_leaves_practice_and_quiet_hints_alone() {
        let (mut rt, _, saved) = live_rig(true);
        assert!(page_text(&rt).contains("Spelling in other apps"));
        let before = rt.state.info.config.clone();
        let key = "spelling-other-apps-switch";
        rt.update(|_, tx| tx.focus_when_shown(key, true));
        frame(&mut rt, 0.3);
        crate::settings::tests::click(&mut rt, key);
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            [SettingsChange::LiveSpellingOtherApps(true)]
        );
        assert!(rt.state.info.config.live_spelling_other_apps);
        crate::settings::tests::click(&mut rt, key);
        assert_eq!(rt.state.info.config, before);
    }

    #[test]
    fn live_spelling_is_off_by_default_and_asks_nothing() {
        assert!(!Model::new(false).info.config.live_spelling_practice);
        let (mut rt, spelled, saved) = live_rig(false);
        type_chars(&mut rt, " teh ");
        assert!(
            spelled.lock().unwrap().is_empty(),
            "no live check while off"
        );
        assert!(rt.state.writing_practice.live.offer().is_none());
        assert!(page_text(&rt).contains("Live spelling"));
        // The switch saves the opt-in, and only for this field.
        crate::settings::tests::click(&mut rt, "writing-live-spelling-switch");
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            [SettingsChange::LiveSpellingPractice(true)]
        );
        assert!(rt.state.info.config.live_spelling_practice);
        crate::settings::tests::click(&mut rt, "writing-live-spelling-switch");
        assert!(!rt.state.info.config.live_spelling_practice);
    }

    #[test]
    fn live_spelling_offers_one_fix_and_waits_for_the_writer() {
        let (mut rt, spelled, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        let start = rt.state.writing_practice.input.text.clone();
        type_chars(&mut rt, " teh");
        // The first space finished the seeded "today.", which is clean.
        assert_eq!(
            spelled.lock().unwrap().len(),
            1,
            "\"teh\" is not finished yet"
        );
        assert!(rt.state.writing_practice.live.offer().is_none());
        type_chars(&mut rt, " ");
        assert_eq!(spelled.lock().unwrap().len(), 2);
        assert!(page_text(&rt).contains("teh → the"));
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} teh ")
        );

        // Escape keeps the word, and the paused check leaves that occurrence alone.
        key(&mut rt, Key::Escape, Mods::default());
        assert!(rt.state.writing_practice.live.offer().is_none());
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} teh ")
        );
        key(&mut rt, Key::Enter, Mods::default());
        assert!(
            page_text(&rt).contains("2 to fix"),
            "the kept word is left out"
        );
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{PRACTICE_FIXED} teh ")
        );

        // The same word elsewhere is still offered. Enter accepts, and Undo restores it.
        type_chars(&mut rt, "dog teh ");
        assert!(page_text(&rt).contains("teh → the"));
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{PRACTICE_FIXED} teh dog the ")
        );
        assert!(page_text(&rt).contains("Undo"));
        undo(&mut rt);
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{PRACTICE_FIXED} teh dog teh ")
        );
        // Clean words ask once and offer nothing.
        let asked = spelled.lock().unwrap().len();
        type_chars(&mut rt, "ok ");
        assert_eq!(spelled.lock().unwrap().len(), asked + 1);
        assert!(rt.state.writing_practice.live.offer().is_none());
    }

    #[test]
    fn live_spelling_buttons_accept_keep_and_undo_by_pointer() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        let start = rt.state.writing_practice.input.text.clone();
        type_chars(&mut rt, " teh ");
        crate::settings::tests::click(&mut rt, "writing-live-accept");
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} the ")
        );
        crate::settings::tests::click(&mut rt, "writing-live-undo");
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} teh ")
        );
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        type_chars(&mut rt, "runing ");
        assert!(page_text(&rt).contains("runing → running"));
        crate::settings::tests::click(&mut rt, "writing-live-keep");
        assert!(rt.state.writing_practice.live.offer().is_none());
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} teh runing ")
        );
    }

    #[test]
    fn live_spelling_answers_the_fix_shortcut_without_practice_words() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        type_chars(&mut rt, " teh ");
        assert!(rt.state.writing_practice.live.offer().is_some());
        rt.update(|model, tx| {
            assert_eq!(
                model.shortcut_fix_writing_practice(tx),
                Some((true, "1 fixed".into()))
            );
        });
        assert!(rt.state.writing_practice.input.text.ends_with(" the "));
        // Only when asked: Check now stays beside the live Undo for the remaining typos.
        frame(&mut rt, 0.1);
        assert!(rt.find("writing-live-undo").is_some());
        crate::settings::tests::click(&mut rt, "writing-practice-action");
        assert!(page_text(&rt).contains("2 to fix"));
    }

    #[test]
    fn an_unanswered_live_offer_gives_way_to_the_paused_check() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|model, _| {
            model.info.config.always_on = true;
            model.info.config.pause = Pause::Ms500;
        });
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        type_chars(&mut rt, " teh ");
        assert!(page_text(&rt).contains("teh → the"));
        // One pause later the offer still holds the paused check back.
        frame(&mut rt, 0.6);
        assert!(page_text(&rt).contains("teh → the"));
        // After one more pause the check runs; the word was not kept, so it is counted.
        frame(&mut rt, 0.6);
        assert!(rt.state.writing_practice.live.offer().is_none());
        assert!(page_text(&rt).contains("3 to fix"));
    }

    #[test]
    fn live_spelling_accept_respects_the_current_dictionary_and_check_now_shows_its_result() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        let start = rt.state.writing_practice.input.text.clone();
        type_chars(&mut rt, " teh ");
        assert!(page_text(&rt).contains("teh → the"));
        // "teh" became a Dictionary word after the offer: Accept writes nothing.
        rt.update(|model, _| {
            model.info.config.dictionary.insert("teh".into());
        });
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} teh ")
        );
        assert!(rt.state.writing_practice.live.offer().is_none());

        // Check now beside a live Undo shows its own outcome, also when nothing is left.
        let (mut rt, _, _) = live_rig(true);
        rt.update(|model, tx| {
            model.writing_practice.input.replace_text("Keep the dog");
            model.edit_writing_practice(tx);
            tx.focus("writing-practice-field", true);
        });
        frame(&mut rt, 0.1);
        type_chars(&mut rt, " teh ");
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(rt.state.writing_practice.input.text, "Keep the dog the ");
        assert!(page_text(&rt).contains("teh → the accepted"));
        crate::settings::tests::click(&mut rt, "writing-practice-action");
        assert!(page_text(&rt).contains("Nothing to fix"));
        assert!(rt.find("writing-live-undo").is_some());
    }

    #[test]
    fn live_undo_follows_the_current_dictionary_and_leaves_ctrl_z_alone_when_it_cannot_run() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        let start = rt.state.writing_practice.input.text.clone();
        type_chars(&mut rt, " teh ");
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} the ")
        );
        assert!(rt.find("writing-live-undo").is_some());
        // A config reload adds "teh" to the Dictionary: restoring it is no longer allowed.
        rt.update(|model, _| {
            model.info.config.dictionary.insert("teh".into());
        });
        frame(&mut rt, 0.1);
        assert!(
            rt.find("writing-live-undo").is_none(),
            "no dead Undo control"
        );
        rt.update(|model, tx| {
            assert!(
                !model.undo_key_writing_practice(tx),
                "Ctrl+Z passes through to the editor"
            );
        });
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} the ")
        );
        // Back out of the Dictionary: one Ctrl+Z restores the word.
        rt.update(|model, _| {
            model.info.config.dictionary.remove("teh");
        });
        frame(&mut rt, 0.1);
        assert!(rt.find("writing-live-undo").is_some());
        undo(&mut rt);
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{start} teh ")
        );
        assert!(rt.find("writing-live-undo").is_none());
    }

    #[test]
    fn live_undo_stays_beside_a_pending_quiet_hints_count() {
        for by_pointer in [true, false] {
            let (mut rt, _, _) = live_rig(true);
            rt.update(|model, _| {
                model.info.config.always_on = true;
                model.info.config.pause = Pause::Ms500;
            });
            rt.update(|_, tx| tx.focus("writing-practice-field", true));
            frame(&mut rt, 0.1);
            let start = rt.state.writing_practice.input.text.clone();
            type_chars(&mut rt, " teh ");
            key(&mut rt, Key::Enter, Mods::default());
            frame(&mut rt, 0.7);
            // The paused check found the sample's two typos; the live fix stays undoable.
            assert!(page_text(&rt).contains("2 to fix"));
            assert!(rt.find("writing-practice-action").is_some(), "Fix stays");
            assert!(rt.find("writing-live-undo").is_some(), "live Undo stays");
            if by_pointer {
                crate::settings::tests::click(&mut rt, "writing-live-undo");
            } else {
                rt.update(|_, tx| tx.focus("writing-practice-field", true));
                frame(&mut rt, 0.1);
                undo(&mut rt);
            }
            assert_eq!(
                rt.state.writing_practice.input.text,
                format!("{start} teh ")
            );
            assert!(rt.find("writing-live-undo").is_none());
        }
    }

    fn text_of(rt: &Runtime<Model>) -> String {
        rt.state.writing_practice.input.text.clone()
    }

    #[test]
    fn check_now_stays_available_while_a_live_offer_is_open() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        let start = text_of(&rt);
        type_chars(&mut rt, " teh ");
        assert!(rt.state.writing_practice.live.offer().is_some());
        crate::settings::tests::click(&mut rt, "writing-practice-check");
        // The offer is withdrawn without a Keep: the full check counts that word too.
        assert!(rt.state.writing_practice.live.offer().is_none());
        assert_eq!(text_of(&rt), format!("{start} teh "));
        assert!(page_text(&rt).contains("3 to fix"));
    }

    #[test]
    fn a_later_offer_keeps_the_earlier_fix_undoable_by_pointer() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        let start = text_of(&rt);
        type_chars(&mut rt, " teh ");
        key(&mut rt, Key::Enter, Mods::default());
        type_chars(&mut rt, "dog runing ");
        assert!(page_text(&rt).contains("runing → running"));
        assert!(rt.find("writing-live-undo").is_some());
        crate::settings::tests::click(&mut rt, "writing-live-undo");
        assert_eq!(text_of(&rt), format!("{start} teh dog runing "));
        assert!(
            page_text(&rt).contains("runing → running"),
            "the later offer stays"
        );
    }

    #[test]
    fn ctrl_z_reaches_the_editor_when_live_undo_cannot_run() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        type_chars(&mut rt, " teh ");
        key(&mut rt, Key::Enter, Mods::default());
        type_chars(&mut rt, "ok");
        let typed = text_of(&rt);
        assert!(typed.ends_with(" the ok"));
        rt.update(|model, _| {
            model.info.config.dictionary.insert("teh".into());
        });
        frame(&mut rt, 0.1);
        undo(&mut rt);
        let after = text_of(&rt);
        assert!(
            !after.contains("today. teh"),
            "live Undo did not write: {after}"
        );
        assert_ne!(after, typed, "the editor's own Undo ran");
    }

    /// Walk acceptance, a second offer, a Dictionary change, Keep, Undo and the full check,
    /// in both help modes, by pointer and by keyboard.
    #[test]
    fn live_spelling_actions_combine_in_both_modes_by_pointer_and_keyboard() {
        for quiet in [false, true] {
            for by_pointer in [false, true] {
                let case = format!("quiet={quiet} pointer={by_pointer}");
                let (mut rt, _, _) = live_rig(true);
                rt.update(|model, _| {
                    model.info.config.always_on = quiet;
                    model.info.config.pause = Pause::Ms1200;
                });
                rt.update(|_, tx| tx.focus("writing-practice-field", true));
                frame(&mut rt, 0.1);
                let start = text_of(&rt);
                let field = |rt: &mut Runtime<Model>| {
                    rt.update(|_, tx| tx.focus("writing-practice-field", true));
                    frame(rt, 0.05);
                };

                // An offer: Accept and Keep, Check now only when asked, no Undo yet.
                type_chars(&mut rt, " teh ");
                assert!(rt.find("writing-live-accept").is_some(), "{case}");
                assert!(rt.find("writing-live-keep").is_some(), "{case}");
                assert_eq!(
                    rt.find("writing-practice-check").is_some(),
                    !quiet,
                    "{case}"
                );
                assert!(rt.find("writing-live-undo").is_none(), "{case}");

                // Accept.
                if by_pointer {
                    crate::settings::tests::click(&mut rt, "writing-live-accept");
                    field(&mut rt);
                } else {
                    key(&mut rt, Key::Enter, Mods::default());
                }
                assert_eq!(text_of(&rt), format!("{start} the "), "{case}");
                assert!(rt.find("writing-live-undo").is_some(), "{case}");

                // A second offer keeps the first fix undoable.
                type_chars(&mut rt, "runing ");
                assert!(page_text(&rt).contains("runing → running"), "{case}");
                assert!(rt.find("writing-live-undo").is_some(), "{case}");

                // A Dictionary change makes that Undo ineligible: no control, no write.
                rt.update(|model, _| {
                    model.info.config.dictionary.insert("teh".into());
                });
                frame(&mut rt, 0.1);
                assert!(rt.find("writing-live-undo").is_none(), "{case}");
                rt.update(|model, tx| assert!(!model.undo_key_writing_practice(tx), "{case}"));
                assert_eq!(text_of(&rt), format!("{start} the runing "), "{case}");
                rt.update(|model, _| {
                    model.info.config.dictionary.remove("teh");
                });
                frame(&mut rt, 0.1);

                // Keep the second offer.
                if by_pointer {
                    crate::settings::tests::click(&mut rt, "writing-live-keep");
                    field(&mut rt);
                } else {
                    key(&mut rt, Key::Escape, Mods::default());
                }
                assert!(rt.state.writing_practice.live.offer().is_none(), "{case}");
                assert_eq!(text_of(&rt), format!("{start} the runing "), "{case}");

                // Undo the first fix.
                if by_pointer {
                    crate::settings::tests::click(&mut rt, "writing-live-undo");
                    field(&mut rt);
                } else {
                    undo(&mut rt);
                }
                assert_eq!(text_of(&rt), format!("{start} teh runing "), "{case}");
                assert!(rt.find("writing-live-undo").is_none(), "{case}");

                // The full check leaves both answered words alone: only the sample's two.
                if quiet {
                    frame(&mut rt, 1.4);
                } else {
                    crate::settings::tests::click(&mut rt, "writing-practice-action");
                }
                assert!(page_text(&rt).contains("2 to fix"), "{case}");
                if by_pointer {
                    crate::settings::tests::click(&mut rt, "writing-practice-action");
                } else {
                    field(&mut rt);
                    key(&mut rt, Key::Enter, Mods::default());
                }
                assert_eq!(
                    text_of(&rt),
                    format!("{PRACTICE_FIXED} teh runing "),
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn turning_live_spelling_off_discards_a_fix_filtered_by_keeps() {
        for quiet in [true, false] {
            let case = format!("quiet={quiet}");
            let (mut rt, _, _) = live_rig(true);
            rt.update(|model, _| {
                model.info.config.always_on = quiet;
                model.info.config.pause = Pause::Ms500;
            });
            rt.update(|_, tx| tx.focus("writing-practice-field", true));
            frame(&mut rt, 0.1);
            let start = text_of(&rt);
            type_chars(&mut rt, " teh ");
            key(&mut rt, Key::Escape, Mods::default());
            if quiet {
                frame(&mut rt, 0.7);
            } else {
                crate::settings::tests::click(&mut rt, "writing-practice-action");
            }
            assert!(
                page_text(&rt).contains("2 to fix"),
                "{case}: the kept word is left out"
            );
            crate::settings::tests::click(&mut rt, "writing-live-spelling-switch");
            frame(&mut rt, 0.1);
            assert!(
                !page_text(&rt).contains("2 to fix"),
                "{case}: the filtered count is gone"
            );
            if quiet {
                // The normal paused check runs again and counts every word.
                frame(&mut rt, 0.7);
                assert!(page_text(&rt).contains("3 to fix"), "{case}");
            } else {
                // Only when asked waits for the writer.
                frame(&mut rt, 0.7);
                assert!(page_text(&rt).contains("Quiet until you ask."), "{case}");
                crate::settings::tests::click(&mut rt, "writing-practice-action");
                assert!(page_text(&rt).contains("3 to fix"), "{case}");
            }
            crate::settings::tests::click(&mut rt, "writing-practice-action");
            assert_eq!(text_of(&rt), format!("{PRACTICE_FIXED} the "), "{case}");
            assert_ne!(text_of(&rt), format!("{start} teh "));
        }
    }

    #[test]
    fn turning_live_spelling_off_keeps_undo_for_an_applied_fix() {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        let start = text_of(&rt);
        key(&mut rt, Key::Enter, Mods::default());
        key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(text_of(&rt), PRACTICE_FIXED);
        crate::settings::tests::click(&mut rt, "writing-live-spelling-switch");
        frame(&mut rt, 0.1);
        assert!(rt.find("writing-practice-undo").is_some());
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        frame(&mut rt, 0.1);
        undo(&mut rt);
        assert_eq!(text_of(&rt), start);
    }

    /// Typing, pausing, accepting, keeping, Undo, switching modes, and turning live
    /// spelling off and on, with pending and applied corrections.
    #[test]
    fn live_spelling_sequences_across_modes_and_toggles() {
        for by_pointer in [false, true] {
            let case = format!("pointer={by_pointer}");
            let (mut rt, spelled, _) = live_rig(true);
            rt.update(|model, _| {
                model.info.config.always_on = true;
                model.info.config.pause = Pause::Ms500;
            });
            rt.update(|_, tx| tx.focus("writing-practice-field", true));
            frame(&mut rt, 0.1);
            let field = |rt: &mut Runtime<Model>| {
                rt.update(|_, tx| tx.focus("writing-practice-field", true));
                frame(rt, 0.05);
            };
            // Type and accept in Quiet hints.
            type_chars(&mut rt, " teh ");
            if by_pointer {
                crate::settings::tests::click(&mut rt, "writing-live-accept");
                field(&mut rt);
            } else {
                key(&mut rt, Key::Enter, Mods::default());
            }
            assert!(text_of(&rt).ends_with("today. the "), "{case}");
            // Pause: the count waits beside the live Undo.
            frame(&mut rt, 0.7);
            assert!(page_text(&rt).contains("2 to fix"), "{case}");
            assert!(rt.find("writing-live-undo").is_some(), "{case}");
            // Switch to Only when asked: the pending count goes, Undo and Check now stay.
            rt.update(|model, _| model.info.config.always_on = false);
            frame(&mut rt, 0.1);
            assert!(rt.find("writing-live-undo").is_some(), "{case}");
            assert!(rt.find("writing-practice-action").is_some(), "{case}");
            // Keep a second offer, then Undo the first fix.
            field(&mut rt);
            type_chars(&mut rt, "runing ");
            if by_pointer {
                crate::settings::tests::click(&mut rt, "writing-live-keep");
                crate::settings::tests::click(&mut rt, "writing-live-undo");
                field(&mut rt);
            } else {
                key(&mut rt, Key::Escape, Mods::default());
                undo(&mut rt);
            }
            assert!(text_of(&rt).ends_with("today. teh runing "), "{case}");
            // Retyping the space after the restored words asks nothing new.
            let asked = spelled.lock().unwrap().len();
            key(&mut rt, Key::Backspace, Mods::default());
            type_chars(&mut rt, " ");
            assert_eq!(spelled.lock().unwrap().len(), asked, "{case}");
            // Turn live spelling off: no offers, no live controls, typing asks nothing.
            crate::settings::tests::click(&mut rt, "writing-live-spelling-switch");
            field(&mut rt);
            type_chars(&mut rt, "teh ");
            assert_eq!(spelled.lock().unwrap().len(), asked, "{case}");
            assert!(rt.find("writing-live-accept").is_none(), "{case}");
            assert!(rt.find("writing-live-undo").is_none(), "{case}");
            // The full check now counts every typo, kept ones included.
            crate::settings::tests::click(&mut rt, "writing-practice-action");
            assert!(page_text(&rt).contains("5 to fix"), "{case}");
            // Turn it back on: fresh state, new words are checked again.
            crate::settings::tests::click(&mut rt, "writing-live-spelling-switch");
            field(&mut rt);
            type_chars(&mut rt, "teh ");
            assert!(page_text(&rt).contains("teh → the"), "{case}");
        }
    }

    /// Every check state the practice row can be in when live spelling is turned off.
    #[derive(Clone, Copy, Debug)]
    enum Before {
        /// Keep removed the only correction: the check said "Nothing to fix".
        EmptyAfterKeep,
        /// A count that left a kept word out.
        PendingAfterKeep,
        /// A clean text checked with nothing kept.
        Clean,
        /// The last check failed.
        Failed,
        /// A full Fix applied, with its Undo.
        AppliedFix,
        /// That Fix undone ("Original restored.").
        Undone,
        /// "Undo skipped. Text changed." No action in this field reaches it (see
        /// `undo_skipped_cannot_arise_in_writing_practice`), so the case sets the phase.
        UndoSkipped,
        /// A live offer open, nothing checked.
        LiveOffer,
        /// A live fix accepted, its Undo available.
        LiveUndo,
    }

    /// Drive the practice field from "I sent teh" into `before`, in Quiet hints or not.
    fn reach(before: Before, quiet: bool) -> Runtime<Model> {
        let (mut rt, _, _) = live_rig(true);
        rt.update(|model, tx| {
            model.info.config.always_on = quiet;
            model.info.config.pause = Pause::Ms500;
            model.writing_practice.input.replace_text("I sent teh");
            model.edit_writing_practice(tx);
            tx.focus("writing-practice-field", true);
        });
        frame(&mut rt, 0.1);
        let check = |rt: &mut Runtime<Model>| {
            if quiet {
                frame(rt, 0.7);
            } else {
                crate::settings::tests::click(rt, "writing-practice-action");
            }
        };
        match before {
            Before::EmptyAfterKeep => {
                type_chars(&mut rt, " ");
                key(&mut rt, Key::Escape, Mods::default());
                check(&mut rt);
                assert!(page_text(&rt).contains("Nothing to fix"));
            }
            Before::PendingAfterKeep => {
                type_chars(&mut rt, " ");
                key(&mut rt, Key::Escape, Mods::default());
                type_chars(&mut rt, "runing");
                check(&mut rt);
                assert!(page_text(&rt).contains("1 to fix"));
            }
            Before::Clean => {
                rt.update(|model, tx| {
                    model.writing_practice.input.replace_text("I sent the");
                    model.edit_writing_practice(tx);
                });
                check(&mut rt);
                assert!(page_text(&rt).contains("Nothing to fix"));
            }
            Before::Failed => {
                let engine = rt.state.on_practice.take();
                rt.update(|model, tx| model.advance_writing_practice(tx));
                frame(&mut rt, 0.1);
                assert!(page_text(&rt).contains("Correction engine unavailable"));
                rt.state.on_practice = engine;
            }
            Before::AppliedFix | Before::Undone => {
                rt.update(|model, tx| model.fix_writing_practice(tx));
                frame(&mut rt, 0.1);
                assert_eq!(text_of(&rt), "I sent the");
                if matches!(before, Before::Undone) {
                    undo(&mut rt);
                    assert!(page_text(&rt).contains("Original restored."));
                }
            }
            Before::UndoSkipped => {
                rt.update(|model, tx| model.fix_writing_practice(tx));
                rt.state.writing_practice.state.phase = PracticePhase::UndoSkipped;
                frame(&mut rt, 0.1);
                assert!(page_text(&rt).contains("Undo skipped. Text changed."));
            }
            Before::LiveOffer => {
                type_chars(&mut rt, " ");
                assert!(page_text(&rt).contains("teh → the"));
            }
            Before::LiveUndo => {
                type_chars(&mut rt, " ");
                key(&mut rt, Key::Enter, Mods::default());
                assert_eq!(text_of(&rt), "I sent the ");
                assert!(rt.find("writing-live-undo").is_some());
            }
        }
        rt
    }

    /// UndoSkipped needs Undo to run on a Fixed field whose text changed. In this field any
    /// edit resets the phase to Ready, so Undo is no longer offered: the button goes and
    /// Ctrl+Z reaches the editor. The onboarding practice is where UndoSkipped occurs.
    #[test]
    fn undo_skipped_cannot_arise_in_writing_practice() {
        for (quiet, live) in [(false, false), (false, true), (true, false), (true, true)] {
            let case = format!("quiet={quiet} live={live}");
            let (mut rt, _, _) = live_rig(live);
            rt.update(|model, _| {
                model.info.config.always_on = quiet;
                model.info.config.pause = Pause::Ms1200;
            });
            rt.update(|_, tx| tx.focus("writing-practice-field", true));
            frame(&mut rt, 0.1);
            rt.update(|model, tx| model.fix_writing_practice(tx));
            frame(&mut rt, 0.1);
            assert!(rt.find("writing-practice-undo").is_some(), "{case}");
            type_chars(&mut rt, "x");
            assert_eq!(
                rt.state.writing_practice.state.phase,
                PracticePhase::Ready,
                "{case}"
            );
            assert!(rt.find("writing-practice-undo").is_none(), "{case}");
            rt.update(|model, tx| assert!(!model.undo_key_writing_practice(tx), "{case}"));
            assert_ne!(
                rt.state.writing_practice.state.phase,
                PracticePhase::UndoSkipped,
                "{case}"
            );
        }
    }

    #[test]
    fn turning_live_spelling_off_from_every_check_state() {
        use Before::*;
        for quiet in [true, false] {
            for before in [
                EmptyAfterKeep,
                PendingAfterKeep,
                Clean,
                Failed,
                AppliedFix,
                Undone,
                UndoSkipped,
                LiveOffer,
                LiveUndo,
            ] {
                let case = format!("quiet={quiet} {before:?}");
                let mut rt = reach(before, quiet);
                let text = text_of(&rt);
                // The switch's own change, then less than one pause (500 ms) so no check has
                // run again yet, but long enough for the old status to finish fading out.
                rt.update(|model, _| {
                    model.change(SettingsChange::LiveSpellingPractice(false));
                });
                frame(&mut rt, 0.3);
                assert!(rt.find("writing-live-spelling-switch").is_some(), "{case}");
                // No live controls, and the text is untouched by turning it off.
                for gone in [
                    "writing-live-accept",
                    "writing-live-keep",
                    "writing-live-undo",
                ] {
                    assert!(rt.find(gone).is_none(), "{case}: {gone}");
                }
                assert_eq!(text_of(&rt), text, "{case}");
                let shown = page_text(&rt);
                match before {
                    // An applied Fix keeps its Undo; an Undo's outcome stays as it was.
                    AppliedFix => {
                        assert!(shown.contains("1 fixed"), "{case}");
                        rt.update(|_, tx| tx.focus("writing-practice-field", true));
                        frame(&mut rt, 0.1);
                        undo(&mut rt);
                        assert_eq!(text_of(&rt), "I sent teh", "{case}");
                        continue;
                    }
                    Undone => {
                        assert!(shown.contains("Original restored."), "{case}");
                        continue;
                    }
                    UndoSkipped => {
                        assert!(shown.contains("Undo skipped. Text changed."), "{case}");
                        frame(&mut rt, 0.7);
                        assert!(
                            page_text(&rt).contains("Undo skipped. Text changed."),
                            "{case}: an undo outcome is not a check result"
                        );
                        continue;
                    }
                    // A live fix's Undo goes with live spelling; Ctrl+Z reaches the editor.
                    LiveUndo => {
                        rt.update(|model, tx| {
                            assert!(!model.undo_key_writing_practice(tx), "{case}");
                        });
                    }
                    _ => {}
                }
                // Every check result is gone: no stale count or "Nothing to fix".
                for stale in ["to fix", "Nothing to fix", "Correction engine unavailable"] {
                    assert!(
                        !page_text(&rt).contains(stale),
                        "{case}: {stale} in {}",
                        page_text(&rt)
                            .lines()
                            .filter(|l| l.contains("fix") || l.contains("Quiet"))
                            .collect::<Vec<_>>()
                            .join(" | ")
                    );
                }
                let expected = match before {
                    PendingAfterKeep => "2 to fix",
                    Clean | LiveUndo => "Nothing to fix",
                    _ => "1 to fix",
                };
                if quiet {
                    // The normal pause runs the check again, without more typing.
                    frame(&mut rt, 0.7);
                } else {
                    assert!(page_text(&rt).contains("Quiet until you ask."), "{case}");
                    frame(&mut rt, 0.7);
                    assert!(!page_text(&rt).contains("to fix"), "{case}: waits");
                    crate::settings::tests::click(&mut rt, "writing-practice-action");
                }
                assert!(page_text(&rt).contains(expected), "{case}: {expected}");
                // Turning it back on works.
                crate::settings::tests::click(&mut rt, "writing-live-spelling-switch");
                rt.update(|model, tx| {
                    model.writing_practice.input.replace_text("I sent teh");
                    model.edit_writing_practice(tx);
                    tx.focus("writing-practice-field", true);
                });
                frame(&mut rt, 0.1);
                type_chars(&mut rt, " ");
                assert!(page_text(&rt).contains("teh → the"), "{case}: on again");
            }
        }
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
        assert_eq!(
            page_text(&rt).contains("Corrections send text to OpenAI."),
            !cfg!(feature = "local-only")
        );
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
