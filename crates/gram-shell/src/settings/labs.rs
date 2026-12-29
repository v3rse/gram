//! Optional writing experiments.
use super::{
    Model, Palette, SettingsChange,
    sections::{Section, entry},
    toggle_row,
};

const PEEK_DESCRIPTION: &str =
    "Press Fix to preview all changes. Press Fix again to apply them, or keep typing to dismiss.";

const REVERT_DESCRIPTION: &str =
    "After Fix, click a change to undo just that edit. You have seven seconds to undo the batch.";

const CHECKLIST_DESCRIPTION: &str =
    "Preview every Fix with all changes checked. Uncheck any to skip, then press Fix again.";

const INSTANT_DESCRIPTION: &str =
    "Fix typos offline without an AI model. Review and Quiet hints still use the selected engine.";

const LIVE_DESCRIPTION: &str = "Show a spelling suggestion beside the word as you type. Make the change yourself or keep typing.";

const HOMOPHONES_DESCRIPTION: &str =
    "Ask gram to check whether words like their and they're fit the sentence.";

const WARM_UP_DESCRIPTION: &str =
    "Load the installed model when gram starts so the first local request can start sooner.";

const SPECULATION_DESCRIPTION: &str =
    "Let Local AI predict repeated text with ngram-simple. This can speed up corrections.";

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
            "click-to-revert",
            "Click to revert",
            REVERT_DESCRIPTION,
            "experiment undo single edit change card changecard",
            click_to_revert,
        ),
        entry(
            "pre-checked-checklist",
            "Pre-checked checklist",
            CHECKLIST_DESCRIPTION,
            "experiment peek before fix review select subset",
            pre_checked_checklist,
        ),
        entry(
            "instant-spelling-only-fix",
            "Instant spelling-only Fix",
            INSTANT_DESCRIPTION,
            "experiment local harper no download",
            instant_spelling_only_fix,
        ),
        entry(
            "spelling-other-apps",
            "Spelling in other apps",
            LIVE_DESCRIPTION,
            "live spelling offline typing",
            spelling_other_apps,
        )
        .when(|_| cfg!(target_os = "linux")),
        entry(
            "catch-homophones",
            "Catch homophones",
            HOMOPHONES_DESCRIPTION,
            "experiment correction strictness phrasing confused words were where your you're its it's to too",
            catch_homophones,
        ),
        entry(
            "warm-up-on-startup",
            "Warm up local model at startup",
            WARM_UP_DESCRIPTION,
            "experiment local ai preload warmup login latency",
            warm_up_on_startup,
        ),
        entry(
            "speculative-decoding",
            "Speculative decoding",
            SPECULATION_DESCRIPTION,
            "experiment local model latency n-gram llama-server",
            speculative_decoding,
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

fn click_to_revert(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "click-to-revert",
        title,
        REVERT_DESCRIPTION,
        model.info.config.click_to_revert,
        SettingsChange::ClickToRevert,
    ))
}

fn pre_checked_checklist(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "pre-checked-checklist",
        title,
        CHECKLIST_DESCRIPTION,
        model.info.config.pre_checked_checklist,
        SettingsChange::PreCheckedChecklist,
    ))
}

fn instant_spelling_only_fix(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "instant-spelling-only-fix",
        title,
        INSTANT_DESCRIPTION,
        model.info.config.instant_spelling_only_fix,
        SettingsChange::InstantSpellingOnlyFix,
    ))
}

fn spelling_other_apps(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "spelling-other-apps",
        title,
        LIVE_DESCRIPTION,
        model.info.config.live_spelling_other_apps,
        SettingsChange::LiveSpellingOtherApps,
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

fn warm_up_on_startup(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "warm-up-on-startup",
        title,
        WARM_UP_DESCRIPTION,
        model.info.config.warm_up_on_startup,
        SettingsChange::WarmUpOnStartup,
    ))
}

fn speculative_decoding(title: &'static str, model: &Model, p: Palette) -> Option<rune::El> {
    Some(toggle_row(
        p,
        "speculative-decoding",
        title,
        SPECULATION_DESCRIPTION,
        model.info.config.speculative_decoding,
        SettingsChange::SpeculativeDecoding,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::tests::{click, model, recording, runtime};

    #[test]
    fn change_card_switches_are_independent() {
        let (model, saved) = recording(model(None));
        let before = model.info.config.clone();
        let mut rt = runtime(model);
        click(&mut rt, "nav-labs");
        for key in ["click-to-revert-switch", "pre-checked-checklist-switch"] {
            click(&mut rt, key);
            assert_ne!(rt.state.info.config, before);
            assert!(!rt.state.info.config.peek_before_fix);
            click(&mut rt, key);
            assert_eq!(rt.state.info.config, before);
        }
        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::ClickToRevert(true),
                SettingsChange::ClickToRevert(false),
                SettingsChange::PreCheckedChecklist(true),
                SettingsChange::PreCheckedChecklist(false),
            ]
        );
    }

    #[test]
    fn instant_spelling_only_fix_saves_independently_on_every_platform() {
        let (model, saved) = recording(model(None));
        let before = model.info.config.clone();
        let mut rt = runtime(model);
        click(&mut rt, "nav-writing");
        assert!(rt.find("instant-spelling-only-fix-switch").is_none());
        assert!(rt.find("spelling-other-apps-switch").is_none());
        click(&mut rt, "nav-labs");
        assert_eq!(
            rt.find("spelling-other-apps-switch").is_some(),
            cfg!(target_os = "linux")
        );
        assert!(!rt.state.info.config.instant_spelling_only_fix);
        click(&mut rt, "instant-spelling-only-fix-switch");
        assert!(rt.state.info.config.instant_spelling_only_fix);
        click(&mut rt, "instant-spelling-only-fix-switch");
        assert_eq!(rt.state.info.config, before);
        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::InstantSpellingOnlyFix(true),
                SettingsChange::InstantSpellingOnlyFix(false),
            ]
        );
    }

    #[test]
    fn local_model_switches_save_independently() {
        let (model, saved) = recording(model(None));
        let before = model.info.config.clone();
        let mut rt = runtime(model);
        click(&mut rt, "nav-labs");
        click(&mut rt, "warm-up-on-startup-switch");
        assert!(rt.state.info.config.warm_up_on_startup);
        assert!(!rt.state.info.config.speculative_decoding);
        click(&mut rt, "speculative-decoding-switch");
        click(&mut rt, "warm-up-on-startup-switch");
        assert!(rt.state.info.config.speculative_decoding);
        click(&mut rt, "speculative-decoding-switch");
        assert_eq!(rt.state.info.config, before);
        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::WarmUpOnStartup(true),
                SettingsChange::SpeculativeDecoding(true),
                SettingsChange::WarmUpOnStartup(false),
                SettingsChange::SpeculativeDecoding(false),
            ]
        );
    }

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
