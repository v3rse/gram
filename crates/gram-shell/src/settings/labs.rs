//! Optional writing experiments.
use super::{
    Model, Palette, SettingsChange,
    sections::{Section, entry},
    toggle_row,
};

const PEEK_DESCRIPTION: &str =
    "Press Fix to preview all changes. Press Fix again to apply them, or keep typing to dismiss.";

const HOMOPHONES_DESCRIPTION: &str =
    "Ask gram to check whether words like their and they're fit the sentence.";

pub(super) const SECTION: Section = Section {
    id: "labs",
    title: "Labs",
    description: "These experiments are off by default. They can change or disappear.",
    entries: &[
        entry(
            "peek-before-fix",
            "Peek before Fix",
            PEEK_DESCRIPTION,
            "experiment batch corrections shortcut two taps",
            peek_before_fix,
        ),
        entry(
            "catch-homophones",
            "Catch homophones",
            HOMOPHONES_DESCRIPTION,
            "experiment correction strictness phrasing confused words were where your you're its it's to too",
            catch_homophones,
        ),
    ],
};

fn peek_before_fix(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "peek-before-fix",
        title,
        PEEK_DESCRIPTION,
        model.info.config.peek_before_fix,
        SettingsChange::PeekBeforeFix,
    ))
}

fn catch_homophones(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "catch-homophones",
        title,
        HOMOPHONES_DESCRIPTION,
        model.info.config.catch_homophones,
        SettingsChange::CatchHomophones,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::tests::{click, model, recording, runtime};

    #[test]
    fn homophones_toggle_independently_of_peek() {
        let (model, saved) = recording(model(None));
        let before = model.info.config.clone();
        let mut rt = runtime(model);
        click(&mut rt, "nav-labs");
        assert!(!rt.state.info.config.catch_homophones);
        click(&mut rt, "catch-homophones-switch");
        assert!(rt.state.info.config.catch_homophones);
        assert!(!rt.state.info.config.peek_before_fix);
        click(&mut rt, "catch-homophones-switch");
        assert_eq!(rt.state.info.config, before);
        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::CatchHomophones(true),
                SettingsChange::CatchHomophones(false)
            ]
        );
    }

    #[test]
    fn labs_toggle_only_changes_peek() {
        let (model, saved) = recording(model(None));
        let before = model.info.config.clone();
        let mut rt = runtime(model);
        click(&mut rt, "nav-labs");
        assert!(!rt.state.info.config.peek_before_fix);
        click(&mut rt, "peek-before-fix-switch");
        assert!(rt.state.info.config.peek_before_fix);
        click(&mut rt, "peek-before-fix-switch");
        assert_eq!(rt.state.info.config, before);
        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::PeekBeforeFix(true),
                SettingsChange::PeekBeforeFix(false)
            ]
        );
    }
}
