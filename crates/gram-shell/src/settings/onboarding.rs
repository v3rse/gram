//! First-run Welcome, model choice, in-window Practice, macOS Accessibility, assistance, and shortcut.
//!
//! Linux hands off to the existing SetupGuide after Practice.

use gram_core::{
    AppliedCorrection, OnboardingStep, PRACTICE_TEXT, PracticePhase, Trigger, platform::ScreenRect,
};
use rune::{Color, El, Key, KeyEvent, Shadow, TextStyle, Tx, col, el, row, text, text_input};

use super::sections::{ONLY_WHEN_ASKED, QUIET_HINTS, choice, remote_notice};
use super::{DESCRIPTION, ITEM_TITLE, Model, Palette, UI, button, primary_button, rgb, rgba};
use crate::OrbKind;

const WELCOME_TITLE: TextStyle = TextStyle::new(20.0, 600.0);
const STEP_TITLE: TextStyle = TextStyle::new(16.0, 600.0);
const POPUP_TITLE: TextStyle = TextStyle::new(13.0, 600.0);
const CHANGE_TEXT: TextStyle = TextStyle::new(12.5, 450.0);

pub(super) fn press_on_enter<F: Fn(&mut Model, &mut Tx) + 'static>(el: El, on_press: F) -> El {
    el.on_key(move |model: &mut Model, event: &KeyEvent, tx: &mut Tx| {
        if event.key == Key::Enter
            && !tx.key_repeat()
            && !event.mods.shift
            && !event.mods.ctrl
            && !event.mods.alt
            && !event.mods.cmd
        {
            on_press(model, tx);
            return true;
        }
        false
    })
}

pub(super) fn orb_box(finish: crate::Finish, size: f32, kind: OrbKind, reduced_motion: bool) -> El {
    let side = f64::from(size);
    el().size(size, size).a11y_hidden().child(finish.orb(
        ScreenRect {
            x: 0.0,
            y: 0.0,
            width: side,
            height: side,
        },
        kind,
        0.0,
        reduced_motion,
    ))
}

fn popup_fill(high_contrast: bool) -> Color {
    if high_contrast {
        crate::rgb(17, 21, 29, 1.0)
    } else {
        crate::rgb(22, 28, 39, 0.94)
    }
}

fn popup_border(high_contrast: bool) -> Color {
    if high_contrast {
        crate::rgb(255, 255, 255, 1.0)
    } else {
        rgba(0xFFFFFF, 0.18)
    }
}

pub(super) fn is_undo_shortcut(event: &KeyEvent) -> bool {
    if event.mods.shift || event.mods.alt {
        return false;
    }
    let primary = if cfg!(target_os = "macos") {
        event.mods.cmd
    } else {
        event.mods.ctrl || event.mods.cmd
    };
    match &event.key {
        Key::Command('z') => !event.mods.alt && !event.mods.shift,
        Key::Text(ch) => primary && ch.eq_ignore_ascii_case("z"),
        _ => false,
    }
}

pub(super) fn handle_practice_key(model: &mut Model, event: &KeyEvent, tx: &mut Tx) -> bool {
    if model.shows_practice()
        && is_undo_shortcut(event)
        && matches!(
            model.onboarding.practice().phase,
            PracticePhase::Fixed { .. }
        )
    {
        model.undo_practice(tx);
        return true;
    }
    false
}

pub(super) fn page(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let sheet = match model.onboarding.step() {
        OnboardingStep::Welcome => welcome_sheet(model, p, reduced_motion),
        OnboardingStep::Model => model_sheet(model, p, reduced_motion),
        OnboardingStep::Practice => practice_sheet(model, p, reduced_motion),
        OnboardingStep::Setup => accessibility_sheet(model, p, reduced_motion),
        OnboardingStep::Assistance => assistance_sheet(model, p, reduced_motion),
        OnboardingStep::Shortcut => shortcut_sheet(model, p, reduced_motion),
    };

    col()
        .key("onboarding")
        .w_full()
        .items_center()
        .py(4.0)
        .child(sheet)
}

fn frame(model: &Model, p: Palette, header: El, body: El) -> El {
    col()
        .key("onboarding-sheet")
        .w_full()
        .max_w(462.0)
        .padding(24.0)
        .gap(20.0)
        .radius(12.0)
        .fill(p.surface)
        .border(1.0, p.border)
        .on_key(|model: &mut Model, event: &KeyEvent, tx: &mut Tx| {
            handle_practice_key(model, event, tx)
        })
        .child(header)
        .child(body)
        .child(footer(model, p))
}

fn step_position_label(model: &Model, p: Palette) -> El {
    let (current, total) = model.onboarding.step_position().unwrap_or((4, 6));
    let label = format!("{current} of {total}");
    text(label)
        .key("onboarding-step-position")
        .font(DESCRIPTION)
        .color(p.faint)
}

pub(super) fn assistance_key(quiet: bool) -> &'static str {
    if quiet {
        "onboarding-quiet"
    } else {
        "onboarding-asked"
    }
}

fn sheet_header(model: &Model, p: Palette, title: &'static str, reduced_motion: bool) -> El {
    row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(orb_box(p.finish, 24.0, OrbKind::Steady, reduced_motion))
                .child(
                    text(title)
                        .key("onboarding-heading")
                        .role("heading")
                        .level(1)
                        .font(STEP_TITLE)
                        .color(p.text),
                ),
        )
        .child(step_position_label(model, p))
}

fn assistance_sheet(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let quiet = model.preview_assistance();
    let header = sheet_header(model, p, "How much help do you want?", reduced_motion);
    let options = [
        (
            false,
            ONLY_WHEN_ASKED,
            "Run a full check of the current text field when you press the shortcut.",
        ),
        (
            true,
            QUIET_HINTS,
            "gram checks when you pause typing and shows a small hint, such as “2 to fix”. It never changes your text by itself.",
        ),
    ];
    let radios = col()
        .key("onboarding-assistance")
        .role("radiogroup")
        .label("Assistance level")
        .gap(8.0)
        .children(options.map(|(value, title, description)| {
            let select = move |model: &mut Model, _: &mut Tx| model.assistance_draft = Some(value);
            press_on_enter(
                choice(
                    p,
                    assistance_key(value).into(),
                    title,
                    description,
                    quiet == value,
                    select,
                )
                .tab_index(if quiet == value { 0 } else { -1 }),
                select,
            )
        }))
        .on_key(|model: &mut Model, event: &KeyEvent, tx: &mut Tx| {
            if !matches!(event.key, Key::Left | Key::Right | Key::Up | Key::Down)
                || tx.key_repeat()
                || event.mods.shift
                || event.mods.ctrl
                || event.mods.alt
                || event.mods.cmd
            {
                return false;
            }
            let quiet = !model.preview_assistance();
            model.assistance_draft = Some(quiet);
            tx.focus_when_shown(assistance_key(quiet), true);
            true
        });
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(radios)
        .child(assistance_preview(p, quiet));
    if let Some(notice) = model.info.corrections_notice() {
        body = body.child(remote_notice(p, "onboarding-remote-notice", [notice]));
    }
    frame(
        model,
        p,
        header,
        body.child(
            text("Continue saves your choice. You can change it later in Settings.")
                .font(DESCRIPTION)
                .color(p.muted)
                .wrap(),
        ),
    )
}

fn shortcut_sheet(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let (label, status) = if let Some(hotkeys) = model.info.hotkeys() {
        let key = model
            .info
            .keys
            .iter()
            .find(|key| key.trigger == Trigger::Fix);
        (
            crate::platform::format_chord(hotkeys.get(Trigger::Fix)),
            super::hotkeys::binding_status(&hotkeys, key),
        )
    } else {
        (
            "Unavailable".into(),
            "Shortcut settings are unavailable.".into(),
        )
    };
    let assistance = if model.info.config.always_on {
        QUIET_HINTS
    } else {
        ONLY_WHEN_ASKED
    };
    let card = col()
        .key("onboarding-shortcut-card")
        .padding(12.0)
        .gap(6.0)
        .radius(8.0)
        .fill(p.input_bg)
        .border(1.0, p.border)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    text("Fix the current text field")
                        .font(ITEM_TITLE)
                        .color(p.text)
                        .wrap(),
                )
                .child(
                    text(label)
                        .key("onboarding-fix-key")
                        .font(ITEM_TITLE)
                        .color(p.text),
                ),
        )
        .child(
            text(status)
                .key("onboarding-fix-status")
                .font(DESCRIPTION)
                .color(p.muted)
                .wrap(),
        );
    let body = col()
        .w_full()
        .gap(12.0)
        .children(
            (!model.guided_accessibility_setup)
                .then(|| text("One shortcut to remember.").font(UI).color(p.muted)),
        )
        .child(card)
        .child(
            text(format!("Assistance: {assistance}"))
                .font(DESCRIPTION)
                .color(p.muted),
        );
    frame(
        model,
        p,
        sheet_header(model, p, "You’re all set", reduced_motion),
        body,
    )
}

fn assistance_preview(p: Palette, quiet: bool) -> El {
    let status = if quiet {
        let label = "2 to fix";
        let rect = ScreenRect {
            x: 0.0,
            y: 2.0,
            width: crate::label_width(label),
            height: 22.0,
        };
        el().key("assistance-hint")
            .role("status")
            .label(label)
            .size(rect.width as f32, 26.0)
            .child(
                crate::capsule(
                    rect,
                    label,
                    Some(crate::Tone::Warm(0.0)),
                    false,
                    false,
                    false,
                    p.finish,
                )
                .a11y_hidden(),
            )
    } else {
        row().h(26.0).items_center().child(
            text("Waiting for your shortcut")
                .key("assistance-waiting")
                .role("status")
                .font(DESCRIPTION)
                .color(p.muted),
        )
    };
    col()
        .key("assistance-preview")
        .role("group")
        .label("Preview")
        .w_full()
        .gap(4.0)
        .padding(10.0)
        .radius(8.0)
        .fill(p.input_bg)
        .border(1.0, p.border)
        .child(
            text("Preview")
                .font(DESCRIPTION)
                .color(p.muted)
                .a11y_hidden(),
        )
        .child(
            text(PRACTICE_TEXT)
                .key("assistance-sentence")
                .font(ITEM_TITLE)
                .color(p.text),
        )
        .child(status)
}

fn accessibility_sheet(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let header = sheet_header(model, p, "Set up gram", reduced_motion);
    let body = col()
        .w_full()
        .gap(12.0)
        .child(super::setup::accessibility_card(model, p))
        .child(
            text("gram never reads password fields.")
                .key("onboarding-privacy")
                .font(UI)
                .color(p.muted)
                .wrap(),
        );

    frame(model, p, header, body)
}

fn welcome_sheet(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let header = row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            text("Welcome to gram")
                .key("onboarding-heading")
                .role("heading")
                .level(1)
                .font(WELCOME_TITLE)
                .color(p.text),
        )
        .child(step_position_label(model, p));

    let body = col()
        .w_full()
        .items_center()
        .gap(10.0)
        .py(6.0)
        .child(orb_box(p.finish, 52.0, OrbKind::Steady, reduced_motion).key("welcome-orb"))
        .child(
            text("gram checks your writing in any text field on your desktop and lets you accept or skip each fix.")
                .key("onboarding-copy")
                .font(UI)
                .color(p.muted)
                .wrap(),
        )
        .child(super::toggle_row(
            p,
            "welcome-stats",
            gram_core::telemetry::TITLE,
            &format!("{}. {}", gram_core::telemetry::RECOMMENDATION, gram_core::telemetry::DESCRIPTION),
            model.info.config.telemetry.enabled,
            super::SettingsChange::Telemetry,
        ));

    frame(model, p, header, body)
}

fn model_sheet(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let mut body = col().w_full().gap(10.0)
        .child(text("Local AI runs on this computer. Model sizes exclude the shared runtime. You can skip the download and practice offline.")
            .font(UI).color(p.muted).wrap())
        .child(super::rewrite::model_picker(model, p, "Local model"));
    if let Some(error) = &model.list_error {
        body = body.child(
            text(error.clone())
                .role("alert")
                .font(DESCRIPTION)
                .color(p.danger)
                .wrap(),
        );
    }
    if !cfg!(feature = "local-only") {
        body = body.child(text("To use your own AI, skip this download and choose a provider in Settings → Models.")
            .font(DESCRIPTION).color(p.muted).wrap());
    }
    frame(
        model,
        p,
        sheet_header(model, p, "Choose your model", reduced_motion),
        body,
    )
}

fn practice_sheet(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let header = row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            row()
                .items_center()
                .gap(10.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(orb_box(p.finish, 24.0, OrbKind::Steady, reduced_motion))
                .child(
                    text("Practice fixing and undoing")
                        .key("onboarding-heading")
                        .role("heading")
                        .level(1)
                        .font(STEP_TITLE)
                        .color(p.text)
                        .wrap(),
                ),
        )
        .child(step_position_label(model, p));

    frame(
        model,
        p,
        header,
        practice_controls(model, p, reduced_motion),
    )
}

/// Practice and the Mac Help card use one editor, correction result and guarded Undo.
pub(super) fn practice_controls(model: &Model, p: Palette, reduced_motion: bool) -> El {
    let enter = crate::platform::ENTER_KEY_HINT;
    let undo = crate::platform::UNDO_KEY_HINT;
    let hint = if model.guided_accessibility_setup {
        let live = model
            .info
            .keys
            .iter()
            .find(|key| key.trigger == Trigger::Fix && !key.unreadable)
            .and_then(|key| key.label.as_deref());
        match live {
            Some(label) => format!(
                "Choose Fix or press {} or {enter} in the sample. Choose Undo or press {undo} to restore your text.",
                crate::platform::format_key_hint(label)
            ),
            None => format!(
                "The Fix shortcut is unavailable. Edit the sample, then choose Fix or press {enter}. Undo with {undo}."
            ),
        }
    } else {
        format!("Click the orb or press {enter} to fix the typos below, then press Undo or {undo}.")
    };

    let phase = &model.onboarding.practice().phase;
    let is_fixed = matches!(phase, PracticePhase::Fixed { .. });
    let focused = model.practice.focused;
    let border_color = if focused || is_fixed {
        p.accent_text
    } else {
        p.control
    };

    let field_row = row()
        .key("practice-field-row")
        .w_full()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .radius(8.0)
        .fill(p.input_bg)
        .border(if focused || is_fixed { 1.5 } else { 1.0 }, border_color)
        .child(
            text_input(&model.practice, ITEM_TITLE)
                .single_line()
                .key("practice-field")
                .label("Practice text")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .color(p.text)
                .caret(p.accent_text, p.selected)
                .on_edit(|model: &mut Model| &mut model.practice)
                .on_submit(|model: &mut Model, tx: &mut Tx| model.fix_practice(tx))
                .on_input_key(|model: &mut Model, event: &KeyEvent, tx: &mut Tx| {
                    handle_practice_key(model, event, tx)
                }),
        )
        .child(press_on_enter(
            row()
                .key("practice-orb")
                .role("button")
                .label("Fix sentence")
                .focusable(true)
                .padding(4.0)
                .radius(14.0)
                .hover(p.selected)
                .on_press_tx(|model: &mut Model, tx: &mut Tx| model.fix_practice(tx))
                .child(orb_box(p.finish, 22.0, OrbKind::Steady, reduced_motion)),
            |model, tx| model.fix_practice(tx),
        ));

    let deck = practice_deck(model, phase, p, reduced_motion);

    col()
        .w_full()
        .gap(14.0)
        .child(
            text(hint)
                .key("onboarding-copy")
                .font(UI)
                .color(p.muted)
                .wrap(),
        )
        .child(field_row)
        .child(deck)
}

fn practice_deck(model: &Model, phase: &PracticePhase, p: Palette, reduced_motion: bool) -> El {
    let deck = col().key("practice-deck").w_full();
    let effective = if !matches!(phase, PracticePhase::Ready | PracticePhase::Fixed { .. })
        && model.practice.text != model.onboarding.practice().text
    {
        &PracticePhase::Ready
    } else {
        phase
    };
    match effective {
        PracticePhase::Ready => deck.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    text("Ready to check this text")
                        .key("practice-status")
                        .font(DESCRIPTION)
                        .color(p.faint),
                )
                .child(press_on_enter(
                    button(p, "practice-fix".into(), "Fix", |model, tx| {
                        model.fix_practice(tx);
                    }),
                    |model, tx| model.fix_practice(tx),
                )),
        ),
        PracticePhase::Fixed { changes, undo } => {
            let (changes, status) = if undo.applies_to(&model.practice.text) {
                (changes.as_slice(), phase.status_label().unwrap_or_default())
            } else {
                (
                    &[][..],
                    "Text changed. Click the orb to check again.".into(),
                )
            };
            deck.child(fixed_popup_card(changes, status, p.finish, reduced_motion))
        }
        PracticePhase::Undone
        | PracticePhase::UndoSkipped
        | PracticePhase::NothingToFix
        | PracticePhase::Failed(_) => {
            let (bg, fg) = match phase {
                PracticePhase::Undone => (p.success_bg, p.success),
                PracticePhase::UndoSkipped | PracticePhase::NothingToFix => {
                    (p.warning_bg, p.warning)
                }
                PracticePhase::Failed(_) => (p.input_bg, p.danger),
                PracticePhase::Ready | PracticePhase::Fixed { .. } => unreachable!(),
            };
            let label = phase.status_label().unwrap_or_default();
            deck.child(
                row()
                    .key("practice-outcome")
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .padding(12.0)
                    .radius(8.0)
                    .fill(bg)
                    .border(1.0, p.border)
                    .child(
                        row()
                            .items_center()
                            .gap(8.0)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .child(orb_box(p.finish, 18.0, OrbKind::Steady, reduced_motion))
                            .child(
                                text(label)
                                    .key("practice-status")
                                    .role("status")
                                    .font(UI)
                                    .color(fg)
                                    .wrap(),
                            ),
                    )
                    .child(press_on_enter(
                        button(p, "practice-retry".into(), "Try again", |model, tx| {
                            model.reset_practice(tx)
                        }),
                        |model, tx| model.reset_practice(tx),
                    )),
            )
        }
    }
}

fn fixed_popup_card(
    changes: &[AppliedCorrection],
    status: String,
    finish: crate::Finish,
    reduced_motion: bool,
) -> El {
    let high_contrast = finish.high_contrast;
    let primary = finish.ink();
    let muted = finish.muted();
    let undo_label = format!("Undo ({})", crate::platform::UNDO_KEY_HINT);
    let mut card = col()
        .key("practice-popup")
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .radius(10.0)
        .fill(popup_fill(high_contrast))
        .border(
            if high_contrast { 1.5 } else { 1.0 },
            popup_border(high_contrast),
        );
    if !high_contrast && let Some((_, body, _)) = finish.matte() {
        card = card.fill(body);
    } else if !high_contrast {
        card = card.box_shadow(Shadow {
            x: 0.0,
            y: 5.0,
            blur: 8.0,
            spread: -1.0,
            color: crate::rgb(8, 18, 36, 0.25),
            inset: false,
        });
    }

    let undo_btn = press_on_enter(
        row()
            .key("practice-undo")
            .role("button")
            .label("Undo")
            .description(undo_label)
            .focusable(true)
            .h(28.0)
            .px(12.0)
            .items_center()
            .radius(6.0)
            .fill(primary)
            .focus_ring(2.0, 1.0, primary)
            .hover(crate::rgb(255, 255, 255, 1.0))
            .border(1.0, popup_border(high_contrast))
            .on_press_tx(|model: &mut Model, tx: &mut Tx| {
                model.undo_practice(tx);
            })
            .child(text("Undo").font(UI).color(rgb(0x11151D)).a11y_hidden()),
        |model, tx| {
            model.undo_practice(tx);
        },
    );

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(orb_box(finish, 18.0, OrbKind::Steady, reduced_motion))
                .child(
                    text(status)
                        .key("practice-status")
                        .role("status")
                        .font(POPUP_TITLE)
                        .color(primary),
                ),
        )
        .child(undo_btn);

    let mut rows = col().w_full().gap(4.0);
    for (index, change) in changes.iter().take(4).enumerate() {
        rows = rows.child(
            row()
                .key(format!("practice-change-{index}"))
                .w_full()
                .items_center()
                .gap(6.0)
                .child(text(change.before.clone()).font(CHANGE_TEXT).color(muted))
                .child(text("\u{2192}").font(CHANGE_TEXT).color(crate::green()))
                .child(
                    text(change.after.clone())
                        .font(TextStyle::new(12.5, 550.0))
                        .color(primary),
                ),
        );
    }
    if changes.len() > 4 {
        rows = rows.child(
            text(format!("+{} more", changes.len() - 4))
                .font(CHANGE_TEXT)
                .color(muted),
        );
    }

    card.child(header).child(rows)
}

fn footer(model: &Model, p: Palette) -> El {
    let left = if model.onboarding.can_go_back() {
        press_on_enter(
            button(p, "onboarding-back".into(), "Back", |model, tx| {
                model.onboarding_back(tx);
            }),
            |model, tx| model.onboarding_back(tx),
        )
    } else {
        el().w(0.0).a11y_hidden()
    };

    let primary_label = if model.onboarding.step() == OnboardingStep::Shortcut {
        "Done"
    } else {
        "Continue"
    };
    let right = row()
        .items_center()
        .gap(8.0)
        .child(press_on_enter(
            button(p, "onboarding-skip".into(), "Skip", |model, tx| {
                model.onboarding_skip(tx);
            }),
            |model, tx| model.onboarding_skip(tx),
        ))
        .child(press_on_enter(
            primary_button(
                p,
                "onboarding-continue".into(),
                primary_label,
                |model, tx| {
                    model.onboarding_advance(tx);
                },
            ),
            |model, tx| model.onboarding_advance(tx),
        ));

    row()
        .key("onboarding-footer")
        .pt(4.0)
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(left)
        .child(right)
}
