//! One sheet owns the draft, diagnostic snapshot and receipt channel. Closing
//! the window drops all three, so a late reply cannot reach another report.
use std::sync::{
    Arc,
    mpsc::{self, Receiver, Sender, TryRecvError},
};

use gram_core::feedback::{Category, Draft};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text, text_input};

use super::{
    DESCRIPTION, DISPLAY, ITEM_TITLE, Model, Palette, SHARED, UI, button, onboarding,
    primary_button, setting_row,
};

pub trait Feedback: Send {
    /// Render the full request against a fixed, already redacted snapshot.
    fn render(&self, draft: &Draft<'_>) -> String;
    /// Return the receipt ID, or drop the sender if delivery was not confirmed.
    fn send(&self, body: String, reply: Sender<u64>);
}

pub type OnFeedback = Arc<dyn Fn(Sender<Box<dyn Feedback>>) + Send + Sync>;

enum Status {
    Closed,
    Loading(Receiver<Box<dyn Feedback>>),
    Unavailable,
    Editing,
    Sending(Receiver<u64>, String),
    Failed { report: String, copied: bool },
    Sent(u64),
}

pub(super) struct Dialog {
    category: Category,
    message: TextEdit,
    email: TextEdit,
    attach: bool,
    preview: bool,
    error: Option<&'static str>,
    session: Option<Box<dyn Feedback>>,
    status: Status,
}

impl Default for Dialog {
    fn default() -> Self {
        Self {
            category: Category::Bug,
            message: TextEdit::new(""),
            email: TextEdit::new(""),
            attach: true,
            preview: false,
            error: None,
            session: None,
            status: Status::Closed,
        }
    }
}

pub(super) fn entry(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(setting_row(
        p,
        "feedback",
        title,
        "Report a bug, an app compatibility issue or an idea.",
        button(p, "open-feedback".into(), title, open),
    ))
}

fn open(model: &mut Model, tx: &mut Tx) {
    if model.feedback.is_open() {
        return;
    }
    let prepare = SHARED.lock().unwrap().on_feedback.clone();
    let (ready, rx) = mpsc::channel();
    if let Some(prepare) = prepare {
        prepare(ready);
    }
    model.recording = None;
    model.feedback.status = Status::Loading(rx);
    tx.focus_when_shown("feedback-message", false);
}

pub(super) fn close(model: &mut Model, tx: &mut Tx) {
    if matches!(model.feedback.status, Status::Sending(..)) {
        return;
    }
    *model.feedback = Dialog::default();
    if model.page == super::Page::Help && !model.in_onboarding() {
        tx.focus_when_shown("open-feedback", false);
    }
}

pub(super) fn poll(model: &mut Model, tx: &mut Tx) -> bool {
    let requested = std::mem::take(&mut SHARED.lock().unwrap().show_feedback);
    if requested {
        open(model, tx);
    }
    let dialog = &mut model.feedback;
    dialog.status = match &mut dialog.status {
        Status::Loading(rx) => match rx.try_recv() {
            Ok(session) => {
                dialog.session = Some(session);
                Status::Editing
            }
            Err(TryRecvError::Disconnected) => Status::Unavailable,
            Err(TryRecvError::Empty) => return requested,
        },
        Status::Sending(rx, body) => match rx.try_recv() {
            Ok(id) => {
                tx.focus_when_shown("feedback-close", false);
                Status::Sent(id)
            }
            Err(TryRecvError::Disconnected) => {
                tx.focus_when_shown("feedback-copy", false);
                Status::Failed {
                    report: std::mem::take(body),
                    copied: false,
                }
            }
            Err(TryRecvError::Empty) => return requested,
        },
        _ => return requested,
    };
    true
}

impl Dialog {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self.status, Status::Closed)
    }

    fn draft(&self) -> Draft<'_> {
        Draft {
            category: self.category,
            message: &self.message.text,
            contact_email: &self.email.text,
            attach: self.attach,
        }
    }

    fn send(&mut self) {
        let (Status::Editing, Some(session)) = (&self.status, &self.session) else {
            return;
        };
        let draft = self.draft();
        if let Err(message) = draft.validate() {
            self.error = Some(message);
            return;
        }
        let body = session.render(&draft);
        let (reply, rx) = mpsc::channel();
        session.send(body.clone(), reply);
        self.status = Status::Sending(rx, body);
    }

    pub(super) fn view(&self, p: Palette, titlebar: f32) -> El {
        let header = row()
            .items_center()
            .gap(10.0)
            .child(
                onboarding::orb_box(p.finish, 24.0, crate::OrbKind::Steady, p.reduced_motion)
                    .key("feedback-orb"),
            )
            .child(
                text("Send Feedback")
                    .role("heading")
                    .level(1)
                    .font(DISPLAY)
                    .color(p.text),
            );
        let sheet = col()
            .key("feedback-sheet")
            .role("dialog")
            .label("Send Feedback")
            .w_full()
            .max_w(580.0)
            .padding(22.0)
            .radius(12.0)
            .gap(16.0)
            .fill(p.surface)
            .border(1.0, p.border)
            .child(header);
        let mut actions = row().items_center().justify_end().gap(10.0);
        let close_button = |label| button(p, "feedback-close".into(), label, close);
        let sheet = match &self.status {
            Status::Closed => unreachable!("only open sheets render"),
            Status::Sent(id) => sheet
                .child(text(format!("Feedback received. Your report ID is {id}.")).role("status").font(ITEM_TITLE).color(p.text))
                .child(actions.child(close_button("Done"))),
            Status::Failed { copied, .. } => sheet
                .child(text("Gram could not confirm delivery. Edit the report to try again, or copy it with your message and any email address you entered.").role("alert").font(UI).color(p.text).wrap())
                .child(actions.child(close_button("Close"))
                    .child(button(p, "feedback-edit".into(), "Edit report", |model, tx| {
                        model.feedback.status = Status::Editing;
                        tx.focus_when_shown("feedback-message", false);
                    }))
                    .child(primary_button(p, "feedback-copy".into(), if *copied { "Copied" } else { "Copy report" }, |model, tx| {
                        if let Status::Failed { report, copied } = &mut model.feedback.status {
                            tx.copy(report.clone());
                            *copied = true;
                        }
                    }))),
            Status::Sending(..) => sheet.child(text("Sending feedback…").role("status").font(UI).color(p.text)),
            Status::Unavailable => sheet
                .child(text("Gram could not prepare the report. Close this sheet and try again.").role("alert").font(UI).color(p.danger))
                .child(actions.child(close_button("Close"))),
            Status::Editing | Status::Loading(_) => {
                if let Some(error) = self.error {
                    actions = actions.child(text(error).role("alert").font(DESCRIPTION).color(p.danger).wrap().shrink());
                }
                actions = actions.child(spacer().grow(1.0)).child(close_button("Cancel"));
                if self.session.is_some() {
                    actions = actions.child(primary_button(p, "feedback-send".into(), "Send", |model, _| model.feedback.send()));
                } else {
                    actions = actions.child(text("Preparing…").font(UI).color(p.muted));
                }
                sheet.child(self.form(p)).child(actions)
            }
        };
        col()
            .w_full()
            .h_full()
            .items_center()
            .pt(titlebar + 12.0)
            .pb(12.0)
            .child(spacer().grow(1.0))
            .child(sheet)
            .child(spacer().grow(1.0))
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
    }

    fn form(&self, p: Palette) -> El {
        let categories = row()
            .role("radiogroup")
            .label("Category")
            .gap(7.0)
            .children(
                [
                    (Category::Bug, "Bug"),
                    (Category::AppCompatibility, "App compatibility"),
                    (Category::Idea, "Idea"),
                    (Category::Other, "Other"),
                ]
                .map(|(category, label)| {
                    let active = self.category == category;
                    row()
                        .key(format!("feedback-{label}"))
                        .role("radio")
                        .label(label)
                        .checked(active)
                        .focusable(true)
                        .h(28.0)
                        .px(12.0)
                        .items_center()
                        .radius(7.0)
                        .fill(if active { p.selected } else { p.input_bg })
                        .border(1.0, if active { p.accent_text } else { p.control })
                        .hover(p.hover(active))
                        .on_press(move |model: &mut Model| model.feedback.category = category)
                        .child(
                            text(label)
                                .font(UI)
                                .color(if active { p.accent_text } else { p.text })
                                .a11y_hidden(),
                        )
                }),
            );
        let input = |value: &TextEdit| {
            text_input(value, UI)
                .w_full()
                .color(p.text)
                .caret(p.accent_text, p.selected)
                .on_input_change(|model: &mut Model, _| model.feedback.error = None)
        };
        let frame = |focused| {
            col()
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(7.0)
                .fill(p.input_bg)
                .border(1.0, if focused { p.accent_text } else { p.control })
        };
        let message = col()
            .gap(5.0)
            .child(
                row()
                    .items_center()
                    .justify_between()
                    .child(text("Message").font(ITEM_TITLE).color(p.text))
                    .child(
                        text(format!("{} / 4000", self.message.text.chars().count()))
                            .font(DESCRIPTION)
                            .color(p.faint),
                    ),
            )
            .child(
                frame(self.message.focused).child(
                    col()
                        .key("feedback-editor")
                        .w_full()
                        .h(84.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(
                            input(&self.message)
                                .key("feedback-message")
                                .label("Message")
                                .min_h(84.0)
                                .placeholder("What happened? What did you expect?", p.faint)
                                .wrap_anywhere()
                                .on_edit(|model: &mut Model| &mut model.feedback.message)
                                .on_submit(|model: &mut Model, _| {
                                    model.feedback.message.insert("\n")
                                }),
                        ),
                ),
            )
            .child(
                text("Use at least 5 characters. Do not paste private text or passwords.")
                    .font(DESCRIPTION)
                    .color(p.muted),
            );
        let contact = col()
            .gap(5.0)
            .child(text("Email (optional)").font(ITEM_TITLE).color(p.text))
            .child(
                frame(self.email.focused).child(
                    input(&self.email)
                        .single_line()
                        .key("feedback-email")
                        .label("Email (optional)")
                        .placeholder("Only if you want a reply or a fix notification", p.faint)
                        .on_edit(|model: &mut Model| &mut model.feedback.email),
                ),
            );
        let checkbox = row()
            .key("feedback-attach")
            .role("checkbox")
            .label("Attach diagnostic summary")
            .checked(self.attach)
            .focusable(true)
            .items_center()
            .gap(8.0)
            .on_press(|model: &mut Model| {
                let dialog = &mut model.feedback;
                dialog.attach = !dialog.attach;
            })
            .child(
                el().size(17.0, 17.0)
                    .radius(4.0)
                    .border(1.0, p.control)
                    .fill(if self.attach { p.accent } else { p.input_bg })
                    .items_center()
                    .justify_center()
                    .children(
                        self.attach
                            .then(|| text("✓").font(UI).color(p.accent_ink).a11y_hidden()),
                    ),
            )
            .child(
                text("Attach diagnostic summary")
                    .font(UI)
                    .color(p.text)
                    .a11y_hidden(),
            );
        let preview_label = match (self.preview, self.attach) {
            (true, _) => "Hide preview",
            (false, true) => "Preview attached diagnostics",
            (false, false) => "Preview report",
        };
        let summary = col().gap(7.0)
            .child(row().items_center().justify_between().child(checkbox)
                .child(button(p, "feedback-preview".into(), preview_label, |model, tx| {
                    let dialog = &mut model.feedback;
                    dialog.preview = !dialog.preview;
                    if dialog.preview {
                        tx.scroll_into_view("feedback-json");
                    }
                })))
            .child(text("Adds Accessibility status and up to 30 redacted log lines. Every report includes the Gram version, system details, model tier and a random ID. If you share reliability stats, this is the same ID.").font(DESCRIPTION).color(p.muted).wrap())
            .children(self.session.as_ref().filter(|_| self.preview).map(|session| {
                col().key("feedback-json").w_full().h(154.0).padding(10.0).radius(7.0)
                    .fill(p.input_bg).border(1.0, p.border).focusable(true).label("Report JSON")
                    .child(text(session.render(&self.draft())).font(DESCRIPTION).color(p.text).wrap_anywhere())
                    .scroll(ScrollSpec { stick_bottom: false })
            }));
        col()
            .gap(14.0)
            .child(categories)
            .child(message)
            .child(contact)
            .child(summary)
    }
}
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::settings::{
        self,
        tests::{click, model, page_text, runtime, settings_lock, type_into},
    };
    use rune::Runtime;
    use serde_json::json;

    struct Mock(Sender<(String, Sender<u64>)>);

    impl Feedback for Mock {
        fn render(&self, draft: &Draft<'_>) -> String {
            json!({"category":draft.category, "message":draft.message, "contact_email":draft.email(),
                "diagnostics":draft.attach.then_some("redacted")}).to_string()
        }

        fn send(&self, body: String, reply: Sender<u64>) {
            self.0.send((body, reply)).unwrap();
        }
    }

    pub(in crate::settings) fn sample() -> Box<Dialog> {
        Box::new(Dialog {
            message: TextEdit::new("After I choose Review, the window stays open."),
            session: Some(Box::new(Mock(mpsc::channel().0))),
            status: Status::Editing,
            ..Dialog::default()
        })
    }

    fn refresh(rt: &mut Runtime<Model>) {
        rt.update(|model, tx| assert!(poll(model, tx)));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn help_previews_validates_sends_once_and_copies_the_failed_body() {
        let _lock = settings_lock();
        let (sent, requests) = mpsc::channel();
        settings::set_on_feedback(Arc::new(move |ready| {
            let _ = ready.send(Box::new(Mock(sent.clone())));
        }));
        let mut rt = runtime(model(None));
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        click(&mut rt, "nav-help");
        click(&mut rt, "open-feedback");
        SHARED.lock().unwrap().on_feedback = None;
        refresh(&mut rt);
        assert!(rt.state.feedback.attach);
        assert!(page_text(&rt).contains("Do not paste private text"));
        click(&mut rt, "feedback-send");
        assert!(page_text(&rt).contains("5 to 4000"));
        assert!(requests.try_recv().is_err());
        click(&mut rt, "feedback-Idea");
        type_into(&mut rt, "feedback-message", "Try this");
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.ime(rune::Ime::Commit("idea".into()));
        rt.frame(1.0 / 60.0);
        type_into(&mut rt, "feedback-email", "test@example.invalid");
        click(&mut rt, "feedback-preview");
        let preview = json!({"category":"idea","message":"Try this\nidea","contact_email":"test@example.invalid","diagnostics":"redacted"}).to_string();
        assert!(page_text(&rt).contains(&preview));
        click(&mut rt, "feedback-attach");
        assert!(page_text(&rt).contains("\"diagnostics\":null"));
        click(&mut rt, "feedback-attach");
        click(&mut rt, "feedback-send");
        let (body, reply) = requests.try_recv().unwrap();
        assert_eq!(body, preview);
        assert!(rt.find("feedback-send").is_none());
        assert!(clipboard.text().is_none());
        drop(reply);
        refresh(&mut rt);
        click(&mut rt, "feedback-copy");
        assert_eq!(clipboard.text().as_ref().unwrap().as_str(), preview);
        click(&mut rt, "feedback-edit");
        click(&mut rt, "feedback-send");
        let (retried, reply) = requests.try_recv().unwrap();
        assert_eq!(retried, preview);
        reply.send(123).unwrap();
        refresh(&mut rt);
        assert!(page_text(&rt).contains("report ID is 123"));
        click(&mut rt, "feedback-close");
        assert!(rt.state.feedback.message.text.is_empty());
        assert!(rt.state.feedback.email.text.is_empty());
        assert!(rt.find("open-feedback").is_some());
    }

    #[test]
    fn long_messages_and_preview_scroll_at_the_minimum_window_size() {
        let mut state = model(None);
        state.feedback = sample();
        state.feedback.message = TextEdit::new("x".repeat(4000));
        let mut rt = Runtime::new(
            state,
            settings::view_for_platform::<true>,
            settings::MIN_SIZE,
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        click(&mut rt, "feedback-preview");
        assert!(rt.find("feedback-json").is_some());
        assert_eq!(rt.scroll_at_bottom("feedback-json"), Some(false));
        click(&mut rt, "feedback-close");
        assert!(!rt.state.feedback.is_open());
    }

    #[test]
    fn tray_request_opens_the_sheet_and_preserves_a_draft_on_repeat() {
        let _lock = settings_lock();
        let (sent, _requests) = mpsc::channel();
        settings::set_on_feedback(Arc::new(move |ready| {
            let _ = ready.send(Box::new(Mock(sent.clone())));
        }));
        let mut rt = runtime(model(None));
        settings::request_feedback();
        refresh(&mut rt);
        SHARED.lock().unwrap().on_feedback = None;
        assert!(rt.find("feedback-sheet").is_some());
        assert!(rt.find("sidebar").is_none());
        type_into(&mut rt, "feedback-message", "Keep this draft");
        settings::request_feedback();
        refresh(&mut rt);
        assert_eq!(rt.state.feedback.message.text, "Keep this draft");
        rt.update(close);
        rt.frame(0.0);
        assert!(!rt.state.feedback.is_open());
    }
}
