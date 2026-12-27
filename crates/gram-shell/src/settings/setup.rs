//! The setup wizard and live status view, in Settings → Help & Troubleshooting.
//!
//! First run walks one step at a time with plain-English explanations, a progress bar,
//! and an optional "Technical details" toggle for exact flags and paths. Once completed,
//! the page shows every step as a compact status card with the same practice box.

use gram_core::{
    SetupView, Trigger,
    setup::{StepReport, StepState},
};
use rune::{El, TextStyle, col, el, row, text, text_input};

use super::{
    DESCRIPTION, ITEM_TITLE, Model, Palette, SettingsInfo, SetupAction, UI, button, primary_button,
};

const STEP_TITLE: TextStyle = TextStyle::new(16.0, 600.0);
const DESKTOP_SETUP_KEY: &str = "desktop-text-access";
const MAC_ACCESSIBILITY: &str = "mac-accessibility";
const CORRECTION_ASSETS: &str = "correction-assets";

fn is_unsupported_platform(step: &StepReport) -> bool {
    matches!(
        &step.state,
        StepState::NeedsFix { guidance } if guidance.starts_with("Omarchy was not detected")
    )
}

pub(super) fn page(model: &Model, p: Palette) -> El {
    let view = &model.info.setup;
    let mut column = col().key("setup").gap(16.0);
    if !model.info.setup_changes.is_empty() {
        column = column.child(setup_changes(model, p));
    }
    let has_desktop_setup =
        !model.info.desktop_setup.is_empty() || model.info.desktop_setup_result.is_some();
    if view.steps.is_empty() {
        column = column.child(
            text("Checking your setup…")
                .key("setup-status")
                .font(UI)
                .color(p.muted),
        );
        if has_desktop_setup {
            column = column.child(desktop_setup(model, p));
        }
        return column;
    }
    if view.guided {
        column = column.child(progress_header(view.focus_index, view.steps.len(), p));
        if let Some(step) = view.focused_step() {
            column = column.child(step_card(model, p, step, true));
        }
        if has_desktop_setup {
            column = column.child(desktop_setup(model, p));
        }
    } else {
        if has_desktop_setup {
            column = column.child(desktop_setup(model, p));
        }
        column = column
            .children(
                view.steps
                    .iter()
                    .map(|step| step_card(model, p, step, false)),
            )
            .children(super::rewrite::setup_offer(model, p));
    }
    column
}

pub(super) fn accessibility_step(view: &SetupView) -> Option<&StepReport> {
    view.steps.iter().find(|step| step.id == MAC_ACCESSIBILITY)
}

pub(super) fn accessibility_card(model: &Model, p: Palette) -> El {
    match accessibility_step(&model.info.setup) {
        Some(step) => step_card(model, p, step, false),
        None => text("Checking Accessibility…")
            .role("status")
            .font(UI)
            .color(p.muted),
    }
}

fn desktop_setup(model: &Model, p: Palette) -> El {
    let guided = model.info.setup.guided;
    let expanded = !guided
        || model.expanded_details.contains(DESKTOP_SETUP_KEY)
        || model.info.desktop_setup_result.is_some();
    let mut header = row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(text("Text access for apps").font(ITEM_TITLE).color(p.text));
    if guided && model.info.desktop_setup_result.is_none() {
        header = header.child(button(
            p,
            "desktop-text-access-toggle".into(),
            if expanded { "Hide apps" } else { "Show apps" },
            |model, _| {
                if !model.expanded_details.remove(DESKTOP_SETUP_KEY) {
                    model.expanded_details.insert(DESKTOP_SETUP_KEY.into());
                }
            },
        ));
    }
    let mut list = col()
        .key(DESKTOP_SETUP_KEY)
        .gap(10.0)
        .padding(16.0)
        .radius(10.0)
        .fill(p.surface)
        .child(header);
    if !expanded {
        let count = model.info.desktop_setup.len();
        let summary = if count == 1 {
            "1 app launcher can be updated so gram can reach its text fields.".into()
        } else {
            format!("{count} app launchers can be updated so gram can reach their text fields.")
        };
        return list.child(
            text(summary)
                .key("desktop-text-access-summary")
                .font(DESCRIPTION)
                .color(p.muted)
                .wrap_anywhere(),
        );
    }
    if let Some(result) = &model.info.desktop_setup_result {
        let (message, color) = match result {
            Ok(message) => (message, p.success),
            Err(message) => (message, p.danger),
        };
        list = list.child(text(message.clone()).font(UI).color(color).wrap_anywhere());
    }
    for offer in &model.info.desktop_setup {
        let key = format!("desktop-{}", offer.id);
        let expanded = model.expanded_details.contains(&key);
        let details_key = key.clone();
        let approve = offer.clone();
        let (description, action) = if offer.repair {
            (
                "This launcher no longer has gram's Text access settings. Restoring edits it as it is now; Technical details shows what happens to gram's saved copy.",
                "Restore Text access",
            )
        } else {
            (
                "Update this app's launcher so gram can reach its text fields.",
                "Enable Text access",
            )
        };
        let mut item = col()
            .key(key.clone())
            .gap(8.0)
            .padding(10.0)
            .radius(6.0)
            .border(1.0, p.border)
            .child(text(offer.name.clone()).font(ITEM_TITLE).color(p.text))
            .child(
                text(description)
                    .font(DESCRIPTION)
                    .color(p.muted)
                    .wrap_anywhere(),
            )
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(primary_button(
                        p,
                        format!("{key}-allow"),
                        action,
                        move |model, _| {
                            model.setup_action(SetupAction::EnableTextAccess(approve.clone()));
                        },
                    ))
                    .child(button(
                        p,
                        format!("{key}-details"),
                        if expanded {
                            "Hide details"
                        } else {
                            "Technical details"
                        },
                        move |model, _| {
                            if !model.expanded_details.remove(&details_key) {
                                model.expanded_details.insert(details_key.clone());
                            }
                        },
                    )),
            );
        if expanded {
            for change in &offer.changes {
                item = item
                    .child(
                        text(change.path.clone())
                            .font(DESCRIPTION)
                            .color(p.faint)
                            .wrap_anywhere(),
                    )
                    .child(
                        text(change.preview.clone())
                            .font(DESCRIPTION)
                            .color(p.muted)
                            .wrap_anywhere(),
                    );
            }
        }
        list = list.child(item);
    }
    list
}

fn progress_header(focus_index: usize, total: usize, p: Palette) -> El {
    let current = (focus_index + 1).min(total.max(1));
    let segments = (0..total).map(|index| {
        let color = if index < focus_index {
            p.accent
        } else if index == focus_index {
            p.accent_text
        } else {
            p.border
        };
        el().grow(1.0).h(4.0).radius(2.0).fill(color).a11y_hidden()
    });
    col()
        .key("setup-progress")
        .gap(8.0)
        .child(
            row().items_center().justify_between().child(
                text(format!("Step {current} of {total}"))
                    .key("setup-step-counter")
                    .font(DESCRIPTION)
                    .color(p.muted),
            ),
        )
        .child(row().gap(6.0).children(segments))
}

fn setup_changes(model: &Model, p: Palette) -> El {
    let pending_seq = model
        .info
        .setup_changes
        .iter()
        .rev()
        .find(|change| change.needs_yes)
        .map(|change| change.seq);
    let (heading, subtitle, border) = if pending_seq.is_some() {
        (
            "Permission needed",
            "Review what gram will change before allowing it.",
            p.accent,
        )
    } else {
        (
            "Applying setup changes",
            "gram is updating these setup files.",
            p.border,
        )
    };
    let mut card = col()
        .key("setup-changes")
        .gap(10.0)
        .padding(16.0)
        .radius(10.0)
        .fill(p.surface)
        .border(1.0, border)
        .child(
            col()
                .gap(2.0)
                .child(text(heading).font(ITEM_TITLE).color(p.text))
                .child(text(subtitle).font(DESCRIPTION).color(p.muted)),
        );
    for (index, change) in model.info.setup_changes.iter().enumerate() {
        let mut block = col()
            .key(format!("change-{index}"))
            .gap(4.0)
            .padding(10.0)
            .radius(6.0)
            .fill(p.input_bg)
            .border(1.0, p.border);
        if let Some(path) = &change.path {
            block = block.child(
                text(path.clone())
                    .key(format!("change-{index}-path"))
                    .font(DESCRIPTION)
                    .color(p.faint)
                    .wrap_anywhere(),
            );
        }
        block = block.child(
            text(change.preview.clone())
                .key(format!("change-{index}-preview"))
                .font(UI)
                .color(p.text)
                .wrap_anywhere(),
        );
        card = card.child(block);
    }
    if let Some(seq) = pending_seq {
        card = card.child(
            row()
                .gap(8.0)
                .items_center()
                .child(primary_button(
                    p,
                    "setup-allow".into(),
                    "Allow",
                    move |model, _| model.setup_action(SetupAction::Allow(seq)),
                ))
                .child(button(
                    p,
                    "setup-decline".into(),
                    "Not now",
                    move |model, _| model.setup_action(SetupAction::Decline(seq)),
                )),
        );
    }
    card
}

fn step_card(model: &Model, p: Palette, step: &StepReport, guided: bool) -> El {
    let mut card = col()
        .key(format!("step-{}", step.id))
        .gap(if guided { 14.0 } else { 10.0 })
        .padding(if guided { 20.0 } else { 16.0 })
        .radius(10.0)
        .fill(p.surface)
        .border(1.0, p.border);

    // Header: step title on the left, status pill on the right.
    let mut header = row().items_center().justify_between().gap(12.0).child(
        text(step.title.clone())
            .key(format!("step-title-{}", step.id))
            .font(if guided { STEP_TITLE } else { ITEM_TITLE })
            .color(p.text),
    );
    if step.id == crate::MAC_TRY_IT {
        // Registration is not a successful correction. Only Practice can show a result.
        card = card
            .child(header)
            .child(super::onboarding::practice_controls(
                model,
                p,
                model.reduced_motion,
            ));
        if let StepState::Manual { guidance } = &step.state {
            card = card.child(
                text(guidance.clone())
                    .font(DESCRIPTION)
                    .color(p.warning)
                    .wrap(),
            );
        } else if model
            .info
            .setup
            .steps
            .iter()
            .all(|step| matches!(step.state, StepState::Ready { .. }))
        {
            card = card.child(
                text("You can also try the shortcut in a plain-text TextEdit document.")
                    .font(DESCRIPTION)
                    .color(p.muted)
                    .wrap(),
            );
        }
        return card;
    }
    if step.id != "welcome" {
        header = header.child(status_badge(step, p));
    }
    card = card.child(header);

    // Body copy: manual steps show their exact pasteable instructions directly;
    // every other step uses warm, plain-English guidance with optional technical details.
    match &step.state {
        StepState::Manual { guidance } => {
            card = card
                .child(
                    text("gram leaves this step to you:")
                        .font(UI)
                        .color(p.muted),
                )
                .child(
                    col()
                        .padding(12.0)
                        .radius(6.0)
                        .fill(p.input_bg)
                        .border(1.0, p.border)
                        .child(
                            text(guidance.clone())
                                .key(format!("step-line-{}", step.id))
                                .font(DESCRIPTION)
                                .color(p.text)
                                .wrap_anywhere(),
                        ),
                );
        }
        _ => {
            card = card.child(
                text(friendly_summary(step, &shortcut_names(&model.info)))
                    .key(format!("step-line-{}", step.id))
                    .font(UI)
                    .color(p.muted)
                    .wrap_anywhere(),
            );
        }
    }

    if step.applied_fix && step.needs_app_restart {
        card = card.child(
            text("Restart the affected apps once so they pick up the change. If an app still does not respond, log out and back in.")
                .font(DESCRIPTION)
                .color(p.warning)
                .wrap_anywhere(),
        );
    }

    let fix_still_needed =
        model.attempted_fix.contains(&step.id) && matches!(step.state, StepState::NeedsFix { .. });
    if fix_still_needed
        && !matches!(step.id.as_str(), MAC_ACCESSIBILITY | CORRECTION_ASSETS)
        && !is_unsupported_platform(step)
    {
        card = card.child(
            text("This step still needs attention. Review the details below.")
                .key(format!("step-retry-note-{}", step.id))
                .font(DESCRIPTION)
                .color(p.warning)
                .wrap_anywhere(),
        );
    }

    if step.id == "welcome" {
        card = card.child(
            text("Nothing is changed without your permission. You can review every change before it runs.")
                .font(DESCRIPTION)
                .color(p.faint)
                .wrap_anywhere(),
        );
    }

    // Optional technical details toggle for power users. Unsupported-platform messages are
    // already displayed verbatim above; failed Fix attempts open details automatically.
    if let Some(details) = technical_details(step) {
        let expanded = model.expanded_details.contains(&step.id);
        let toggle_id = step.id.clone();
        let toggle_label = if expanded {
            "Hide technical details"
        } else {
            "Technical details"
        };
        card = card.child(
            row().child(
                row()
                    .key(format!("details-toggle-{}", step.id))
                    .role("button")
                    .label(toggle_label)
                    .focusable(true)
                    .h(24.0)
                    .px(8.0)
                    .items_center()
                    .radius(5.0)
                    .hover(p.selected)
                    .on_press(move |model: &mut Model| {
                        if !model.expanded_details.remove(&toggle_id) {
                            model.expanded_details.insert(toggle_id.clone());
                        }
                    })
                    .child(
                        text(if expanded {
                            "▾ Hide technical details"
                        } else {
                            "▸ Technical details"
                        })
                        .font(DESCRIPTION)
                        .color(p.accent_text)
                        .a11y_hidden(),
                    ),
            ),
        );
        if expanded {
            card = card.child(
                col()
                    .key(format!("step-details-{}", step.id))
                    .padding(10.0)
                    .radius(6.0)
                    .fill(p.input_bg)
                    .border(1.0, p.border)
                    .child(
                        text(details)
                            .font(DESCRIPTION)
                            .color(p.muted)
                            .wrap_anywhere(),
                    ),
            );
        }
    }

    if step.id == "restarts" {
        card = card.child(restarts_list(model, p));
    }

    if step.id == "try-it" {
        card = card.child(practice_box(model, p));
    }

    // Footer actions: Back on the left in guided mode, primary Fix / Continue / Done on the right.
    let can_fix = !is_unsupported_platform(step)
        && matches!(
            (&step.state, step.id.as_str()),
            (
                StepState::NeedsFix { .. },
                "accessibility" | MAC_ACCESSIBILITY | "input-method" | "keys" | CORRECTION_ASSETS
            )
        );
    if can_fix || guided {
        let show_back =
            guided && (model.info.setup.focus_index > 0 || model.onboarding.can_go_back());
        let left = if show_back {
            super::onboarding::press_on_enter(
                button(p, "setup-back".into(), "Back", |model, tx| {
                    model.setup_back(tx);
                }),
                |model, tx| model.setup_back(tx),
            )
        } else {
            el().w(0.0).a11y_hidden()
        };

        let mut right = row().gap(8.0).items_center();
        if can_fix {
            let id = step.id.clone();
            let open_accessibility = id == MAC_ACCESSIBILITY;
            let request_fix = move |model: &mut Model, _: &mut rune::Tx| {
                model.attempted_fix.insert(id.clone());
                model.expanded_details.insert(id.clone());
                model.setup_action(SetupAction::Fix(id.clone()));
            };
            let key = format!("fix-{}", step.id);
            let fix = if open_accessibility {
                let label = "Open Accessibility Settings";
                let action = if model.in_accessibility_setup() {
                    button(p, key, label, request_fix.clone())
                } else {
                    primary_button(p, key, label, request_fix.clone())
                };
                super::onboarding::press_on_enter(action, request_fix)
            } else if step.id == CORRECTION_ASSETS {
                super::onboarding::press_on_enter(
                    primary_button(p, key, "Repair files", request_fix.clone()),
                    request_fix,
                )
            } else {
                primary_button(p, key, "Fix", request_fix)
            };
            right = right.child(fix);
        }
        if guided {
            let label = if step.id == "try-it" && !model.setup_leads_to_assistance() {
                "Done"
            } else {
                "Continue"
            };
            let advance_key = format!("continue-{}", step.id);
            let advance_btn = super::onboarding::press_on_enter(
                if can_fix {
                    button(p, advance_key, label, Model::setup_advance)
                } else {
                    primary_button(p, advance_key, label, Model::setup_advance)
                },
                Model::setup_advance,
            );
            right = right.child(advance_btn);
        }
        card = card.child(
            row()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(left)
                .child(right),
        );
    }

    card
}

fn status_badge(step: &StepReport, p: Palette) -> El {
    let (label, fg, bg) = match (&step.state, step.id.as_str()) {
        (StepState::Ready { warning: None }, _) => ("✓ Ready", p.success, p.success_bg),
        (StepState::Ready { warning: Some(_) }, _) => ("✓ Ready", p.warning, p.warning_bg),
        (StepState::NeedsFix { .. }, MAC_ACCESSIBILITY) => ("Access off", p.warning, p.warning_bg),
        (StepState::NeedsFix { .. }, _) => ("Needs setup", p.warning, p.warning_bg),
        (StepState::Manual { .. }, _) => ("Manual step", p.warning, p.warning_bg),
        (StepState::Blocked { .. }, "try-it") => ("Setup incomplete", p.warning, p.warning_bg),
        (StepState::Blocked { .. }, _) => ("Waiting", p.muted, p.selected),
    };
    let badge = row()
        .key(format!("step-badge-{}", step.id))
        .h(24.0)
        .px(10.0)
        .items_center()
        .radius(12.0)
        .fill(bg)
        .child(text(label).font(DESCRIPTION).color(fg));
    if step.id == MAC_ACCESSIBILITY {
        badge.role("status")
    } else {
        badge
    }
}

fn restarts_list(model: &Model, p: Palette) -> El {
    let mut list = col().gap(6.0);
    if let Some(error) = &model.info.setup.restarts_error {
        return list.child(
            text(error.clone())
                .key("restarts-error")
                .font(DESCRIPTION)
                .color(p.danger)
                .wrap_anywhere(),
        );
    }
    if model.info.setup.restarts.is_empty() {
        return list.child(
            text("No open app needs a restart.")
                .key("restarts-none")
                .font(DESCRIPTION)
                .color(p.faint),
        );
    }
    for app in &model.info.setup.restarts {
        let (mark, status, color) = if app.readable {
            ("✓", "Ready", p.success)
        } else {
            ("○", "Restart to enable", p.warning)
        };
        let mut status_cell = row()
            .items_center()
            .child(text(status).font(DESCRIPTION).color(color));
        if app.readable {
            status_cell =
                status_cell.child(el().key(format!("restart-{}-done", app.name)).a11y_hidden());
        }
        let item = row()
            .key(format!("restart-{}", app.name))
            .h(34.0)
            .px(12.0)
            .items_center()
            .justify_between()
            .radius(6.0)
            .fill(p.input_bg)
            .border(1.0, p.border)
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(text(mark).font(UI).color(color))
                    .child(text(app.name.clone()).font(UI).color(p.text)),
            )
            .child(status_cell);
        list = list.child(item);
    }
    list
}

fn practice_box(model: &Model, p: Palette) -> El {
    let [fix, _, _] = shortcut_names(&model.info);
    let focused = model.practice.focused;
    let is_fixed = model.practice.text.trim() == gram_core::PRACTICE_FIXED;
    let border_color = if is_fixed {
        p.success
    } else if focused {
        p.accent
    } else {
        p.off
    };

    col()
        .key("practice-card")
        .gap(10.0)
        .child(
            row()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text("Practice text box").font(ITEM_TITLE).color(p.text))
                .child(
                    row()
                        .h(22.0)
                        .px(8.0)
                        .items_center()
                        .radius(5.0)
                        .fill(p.input_bg)
                        .border(1.0, p.border)
                        .child(text(fix.clone()).font(DESCRIPTION).color(p.text)),
                ),
        )
        .child(
            text(format!(
                "Click inside the text box below, then press {fix} to fix the mistakes."
            ))
            .key("practice-hint")
            .font(DESCRIPTION)
            .color(p.muted)
            .wrap_anywhere(),
        )
        .child(
            row()
                .key("practice-input-box")
                .w_full()
                .h(44.0)
                .px(14.0)
                .items_center()
                .radius(8.0)
                .fill(p.input_bg)
                .border(if focused || is_fixed { 1.5 } else { 1.0 }, border_color)
                .child(
                    text_input(&model.practice, ITEM_TITLE)
                        .single_line()
                        .key(gram_core::SETUP_SHORTCUT_PRACTICE_FIELD)
                        .label("Practice text")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .color(p.text)
                        .caret(p.accent_text, p.selected)
                        .on_edit(|model: &mut Model| &mut model.practice),
                ),
        )
        .child(
            row()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(if is_fixed {
                    text("✓ Sample fixed.")
                        .key("practice-fixed")
                        .role("status")
                        .font(DESCRIPTION)
                        .color(p.success)
                } else if model.practice.text == gram_core::PRACTICE_TEXT {
                    text("2 seeded typos ready to fix")
                        .font(DESCRIPTION)
                        .color(p.faint)
                } else {
                    text(format!("Press {fix} anytime to check this text"))
                        .font(DESCRIPTION)
                        .color(p.faint)
                })
                .child(button(
                    p,
                    "practice-again".into(),
                    "Try again",
                    |model, _| model.reseed_practice(),
                )),
        )
}

/// Each shortcut as the page names it.
fn shortcut_names(info: &SettingsInfo) -> [String; 3] {
    let hotkeys = info.hotkeys();
    Trigger::ALL.map(|trigger| match &hotkeys {
        Some(hotkeys) => crate::platform::format_chord(hotkeys.get(trigger)),
        None => format!("the {} shortcut", trigger.name()),
    })
}

fn friendly_summary(step: &StepReport, shortcuts: &[String; 3]) -> String {
    let [fix, review, rewrite] = shortcuts;
    if let StepState::NeedsFix { guidance } = &step.state
        && is_unsupported_platform(step)
    {
        return guidance.clone();
    }
    match (&step.state, step.id.as_str()) {
        (_, "welcome") => {
            "gram checks and fixes your writing in any text field on your desktop. The next few steps turn on what gram needs.".into()
        }
        (StepState::Ready { warning: None }, "accessibility") => {
            "Apps can share their text fields with gram.".into()
        }
        (StepState::Ready { .. }, MAC_ACCESSIBILITY) => {
            "Accessibility is on. gram can now read the focused text field.".into()
        }
        (StepState::Ready { warning: Some(_) }, "accessibility") => {
            "Accessibility is set up, with a note you can inspect below.".into()
        }
        (StepState::NeedsFix { .. }, "accessibility") => {
            "Apps need permission to share text fields so gram can read and fix your writing. Click Fix to turn this on automatically.".into()
        }
        (StepState::Ready { warning: None }, "input-method") => {
            "Browsers and desktop apps can accept fixes from gram.".into()
        }
        (StepState::Ready { warning: Some(_) }, "input-method") => {
            "gram's input helper is installed, with a note you can inspect below.".into()
        }
        (StepState::NeedsFix { .. }, "input-method") => {
            "Browsers and apps like Slack or Discord need gram's small input helper so fixes apply cleanly. Click Fix to install it.".into()
        }
        (StepState::Ready { warning: None }, "keys") => {
            format!("Your shortcuts are ready: {fix} to fix, {review} to review, and {rewrite} to rewrite.")
        }
        (StepState::Ready { warning: Some(_) }, "keys") => {
            "Your shortcuts are set up, with a note you can inspect below.".into()
        }
        (StepState::NeedsFix { .. }, "keys") => {
            format!("Add gram's keyboard shortcuts ({fix}, {review}, {rewrite}) so you can trigger gram from any app. Click Fix to set them up.")
        }
        (StepState::Ready { warning: None }, CORRECTION_ASSETS) => {
            "The offline grammar and spelling model is installed and ready.".into()
        }
        (StepState::Ready { warning: Some(_) }, CORRECTION_ASSETS) => {
            "The offline grammar model is installed, with a note you can inspect below.".into()
        }
        (StepState::NeedsFix { .. }, CORRECTION_ASSETS) => {
            "Fast Correction checks text on your device. It needs grammar files. Repair can download missing support files. If you are offline, try again when you reconnect. Practice works offline.".into()
        }
        (StepState::Ready { .. }, "restarts") => {
            "All open apps are ready to work with gram.".into()
        }
        (StepState::NeedsFix { .. }, "restarts") => {
            "Restart these open apps once so they pick up the new settings. They update here automatically once ready.".into()
        }
        (StepState::Ready { .. }, "try-it") => {
            "Test gram right here before closing setup.".into()
        }
        (StepState::Blocked { waiting_on }, "try-it") => {
            format!("Finish {} to complete setup.", friendly_step_name(waiting_on))
        }
        (StepState::Blocked { waiting_on }, _) => {
            format!("Finish {} first, then this step will check automatically.", friendly_step_name(waiting_on))
        }
        (StepState::Ready { warning: None }, _) => "Ready.".into(),
        (StepState::Ready { warning: Some(warning) }, _) => warning.clone(),
        (StepState::NeedsFix { guidance }, _) | (StepState::Manual { guidance }, _) => {
            guidance.clone()
        }
    }
}

fn friendly_step_name(id: &str) -> &str {
    match id {
        "accessibility" => "Accessibility",
        "input-method" => "Input method",
        "keys" => "Keys",
        "correction-assets" => "Correction assets",
        "restarts" => "Restarts",
        other => other,
    }
}

fn technical_details(step: &StepReport) -> Option<String> {
    if is_unsupported_platform(step) || step.id == MAC_ACCESSIBILITY {
        return None;
    }
    match &step.state {
        StepState::Ready {
            warning: Some(warning),
        } => Some(warning.clone()),
        StepState::NeedsFix { guidance } => Some(guidance.clone()),
        StepState::Ready { warning: None }
        | StepState::Manual { .. }
        | StepState::Blocked { .. } => None,
    }
}
