//! A short sample of the active orb, then the resting orb on a real Review card.
use std::time::{Duration, Instant};

use gram_core::{REVIEW_CARD_HEIGHT, ReviewMark, SurfaceFrame, SurfaceTheme, platform::ScreenRect};
use rune::{El, Tx, col, el, text};

use super::{ITEM_TITLE, Model, Page, Palette, SettingsChange, search, sections::choice};
use crate::{OrbKind, ReviewFace, review_card};

const DEMO: Duration = Duration::from_millis(2200);

fn can_animate(model: &Model) -> bool {
    model.window_focused && !model.reduced_motion && !model.preview_reduced.get()
}

pub(super) fn start_preview(model: &mut Model, tx: &mut Tx) {
    if can_animate(model) {
        model.theme_preview = Some(Instant::now());
        tx.wake_after(crate::FRAME);
    }
}

pub(super) fn poll(model: &mut Model, tx: &mut Tx) -> bool {
    if model.page != Page::Theme || !can_animate(model) || search::active(model) {
        return model.theme_preview.take().is_some();
    }
    // Returning from search or another window resumes the calm phase.
    let started = model.theme_preview.get_or_insert_with(|| {
        let now = Instant::now();
        now.checked_sub(DEMO).unwrap_or(now)
    });
    tx.wake_after(if started.elapsed() < DEMO {
        crate::FRAME
    } else {
        crate::REST_FRAME
    });
    true
}

fn preview_frame(elapsed: Duration) -> (OrbKind, f32) {
    match elapsed.checked_sub(DEMO) {
        Some(resting) => (OrbKind::Steady, resting.as_secs_f32()),
        None => (OrbKind::Busy, elapsed.as_secs_f32()),
    }
}

pub(super) fn view(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let choices = [
        (
            SurfaceTheme::Cobalt,
            "Cobalt",
            "Blue pixel orb and translucent navy glass.",
        ),
        (
            SurfaceTheme::Graphite,
            "Graphite",
            "Smoked titanium orb and matte charcoal cards.",
        ),
        (
            SurfaceTheme::Ember,
            "Ember",
            "Glowing crimson lens and matte black cards.",
        ),
    ];
    let selected = model.info.config.theme;
    let options = col()
        .role("radiogroup")
        .label(title)
        .gap(8.0)
        .children(choices.map(|(theme, name, description)| {
            choice(
                p,
                format!("theme-{}", theme.id()),
                name,
                description,
                selected == theme,
                move |model, tx| {
                    if model.info.config.theme == theme
                        || model.change(SettingsChange::Theme(theme))
                    {
                        tx.instant();
                        start_preview(model, tx);
                    }
                },
            )
            .child(super::onboarding::orb_box(
                crate::Finish { theme, ..p.finish },
                26.0,
                OrbKind::Steady,
                true,
            ))
        }));
    Some(
        col()
            .gap(12.0)
            .child(options)
            .child(text("Preview").font(ITEM_TITLE).color(p.text))
            .child(preview(model, p)),
    )
}

fn preview(model: &Model, p: Palette) -> El {
    let rect = ScreenRect {
        x: 0.0,
        y: 8.0,
        width: 340.0,
        height: REVIEW_CARD_HEIGHT,
    };
    let sample = ReviewFace {
        frame: SurfaceFrame::new(),
        label: "Review 1 of 3".into(),
        rect,
        from: "recieve".into(),
        to: "receive".into(),
        before: "Did you ".into(),
        after: " my note?".into(),
        marks: vec![ReviewMark::Pending; 3],
        current: 0,
        use_shortcuts: false,
        keys: [None, None, None],
    };
    let (kind, elapsed) = match model.theme_preview {
        Some(started) if !p.reduced_motion => preview_frame(started.elapsed()),
        _ => (OrbKind::Steady, 0.0),
    };
    let orb = ScreenRect {
        x: rect.width - 18.0,
        y: 0.0,
        width: 36.0,
        height: 36.0,
    };
    col()
        .key("theme-preview")
        .role("img")
        .label("Sample Review card and status orb")
        .items_center()
        .justify_center()
        .h(176.0)
        .radius(10.0)
        .fill(p.surface)
        .border(1.0, p.border)
        .child(
            el().size(358.0, 142.0)
                .a11y_hidden()
                .child(review_card(rect, &sample, false, true, p.finish, false))
                .child(
                    p.finish
                        .orb(orb, kind, elapsed, p.reduced_motion)
                        .instant_changes(),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::tests::{click, element_fill, model, recording, runtime};

    #[test]
    fn orb_motion_preview_keeps_resting_frames_only_while_visible() {
        let mut state = model(None);
        state.page = Page::Theme;
        let elapsed = DEMO + Duration::from_secs(1);
        assert_eq!(preview_frame(Duration::ZERO), (OrbKind::Busy, 0.0));
        assert_eq!(preview_frame(DEMO), (OrbKind::Steady, 0.0));
        assert_eq!(preview_frame(elapsed), (OrbKind::Steady, 1.0));
        state.theme_preview = Some(Instant::now() - elapsed);
        let mut rt = runtime(state);
        assert!(rt.update_if(poll));
        rt.frame(0.0);
        assert_eq!(rt.wake_deadline(), Some(crate::REST_FRAME.as_secs_f64()));
        rt.state.window_focused = false;
        rt.update_if(poll);
        assert!(rt.state.theme_preview.is_none());
        rt.state.window_focused = true;
        assert!(rt.update_if(poll));
        rt.state.search_input = rune::TextEdit::new("graphite");
        rt.update_if(poll);
        assert!(rt.state.theme_preview.is_none());
    }

    #[test]
    fn orb_motion_system_preference_stops_preview_wakes() {
        let mut state = model(None);
        state.page = Page::Theme;
        let mut rt = runtime(state);
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        rt.update(start_preview);
        rt.update_if(poll);
        rt.frame(0.0);
        assert!(rt.state.theme_preview.is_none());
        assert_eq!(rt.wake_deadline(), None);
        rt.set_system_reduced_motion(false);
        rt.frame(0.0);
        assert!(rt.update_if(poll));
        rt.frame(0.0);
        assert_eq!(rt.wake_deadline(), Some(crate::REST_FRAME.as_secs_f64()));
    }

    #[test]
    fn publication_repaints_an_active_overlay_without_restarting_it() {
        use crate::{Mode, SettingsInfo, Visual, settings};
        use std::sync::{Arc, Mutex};
        let _lock = settings::tests::settings_lock();
        let original = settings::SHARED.lock().unwrap().info.clone();
        let visual = Arc::new(Mutex::new(Visual::default()));
        let target = Arc::clone(&visual);
        settings::set_on_theme(move |theme| {
            target.lock().unwrap().set_theme(theme, &mut Tx::default());
        });
        visual.lock().unwrap().show(None, Mode::Busy);
        let started = visual.lock().unwrap().started;
        for theme in SurfaceTheme::ALL {
            let info = SettingsInfo {
                config: gram_core::Config {
                    theme,
                    ..Default::default()
                },
                ..Default::default()
            };
            crate::publish_settings(info);
            let active = visual.lock().unwrap();
            assert_eq!(active.theme, theme);
            assert_eq!(active.started, started);
            assert!(matches!(active.mode, Mode::Busy));
        }
        settings::SHARED.lock().unwrap().on_theme = None;
        crate::publish_settings(original);
    }

    #[test]
    fn opening_theme_requests_the_next_frame_from_sidebar_and_search() {
        for (query, key) in [
            ("", "nav-theme"),
            ("graphite orb", "search-result-surface-theme"),
        ] {
            for reduced in [false, true] {
                let mut state = model(None);
                state.search_input = rune::TextEdit::new(query);
                state.reduced_motion = reduced;
                let mut rt = runtime(state);
                let (x, y) = rt.find(key).unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                assert_eq!(rt.state.page, Page::Theme);
                assert_eq!(rt.state.theme_preview.is_some(), !reduced);
                assert_eq!(
                    rt.wake_deadline(),
                    (!reduced).then_some(crate::FRAME.as_secs_f64()),
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn search_opens_theme_and_the_preview_follows_each_choice() {
        let (mut model, saved) = recording(model(None));
        model.search_input = rune::TextEdit::new("graphite orb");
        let mut rt = runtime(model);
        click(&mut rt, "search-result-surface-theme");
        assert_eq!(rt.state.page, Page::Theme);
        assert!(rt.find("theme-preview").is_some());
        assert!(rt.find("review-accept").is_some());
        for theme in [
            SurfaceTheme::Graphite,
            SurfaceTheme::Ember,
            SurfaceTheme::Cobalt,
        ] {
            click(&mut rt, &format!("theme-{}", theme.id()));
            assert_eq!(rt.state.info.config.theme, theme);
            let elements = rt.elements();
            let fill = |key| element_fill(&elements, key);
            let p = Palette::new(theme, true, false);
            assert_eq!(fill("sidebar"), p.sidebar);
            assert_eq!(fill("content"), p.panel);
            assert_eq!(fill("theme-preview"), p.surface);
            assert_eq!(fill("nav-theme"), p.selected);
            assert_eq!(fill("review-accept"), p.finish.action());
            assert_eq!(
                saved.lock().unwrap().last(),
                Some(&SettingsChange::Theme(theme))
            );
        }
        click(&mut rt, "theme-cobalt");
        assert_eq!(saved.lock().unwrap().len(), 3);
    }
}
