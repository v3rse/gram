//! Optional writing experiments.
use super::{
    Model, Palette, SettingsChange,
    sections::{Section, entry},
    toggle_row,
};

const DESCRIPTION: &str =
    "Press Fix to preview all changes. Press Fix again to apply them, or keep typing to dismiss.";

pub(super) const SECTION: Section = Section {
    id: "labs",
    title: "Labs",
    description: "These experiments are off by default. They can change or disappear.",
    entries: &[entry(
        "peek-before-fix",
        "Peek before Fix",
        DESCRIPTION,
        "experiment batch corrections shortcut two taps",
        peek_before_fix,
    )],
};

fn peek_before_fix(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "peek-before-fix",
        title,
        DESCRIPTION,
        model.info.config.peek_before_fix,
        SettingsChange::PeekBeforeFix,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::tests::{click, model, recording, runtime};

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
