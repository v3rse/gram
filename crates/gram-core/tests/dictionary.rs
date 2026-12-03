use std::pin::pin;

use futures::{FutureExt, channel::mpsc};
use gram_core::{
    Command, Core, Correction, CorrectionPipeline, Trigger,
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
};

#[test]
fn dictionary_additions_and_removals_apply_to_the_next_fix() {
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog"));
    let grammar = FakeCorrector::new([Correction::new(0..3, "the")]);
    let pipeline = CorrectionPipeline::proofbird_only(grammar.clone());
    let dictionary = pipeline.dictionary();
    let mut core = Core::new(adapter.clone(), pipeline, FakeClock::default());

    let mut fix = || {
        let (commands, inbox) = mpsc::unbounded();
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        let mut run = pin!(core.run(inbox, |_| {}));
        assert!(run.as_mut().now_or_never().is_none());
    };

    fix();
    assert_eq!(adapter.field_text().as_deref(), Some("the dog"));

    dictionary.replace(["TEH".to_owned()]);
    adapter.set_field_text("teh dog");
    fix();
    assert_eq!(adapter.field_text().as_deref(), Some("teh dog"));

    dictionary.replace([]);
    fix();
    assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
    assert_eq!(grammar.requests().len(), 3);
}

#[test]
fn a_dictionary_entry_with_digits_is_protected_in_full() {
    // `teh2` is one Dictionary entry. The correction inside it must not apply.
    let adapter = FakePlatformAdapter::new(FakeField::new("teh2 and teh"));
    let grammar = FakeCorrector::new([Correction::new(0..3, "the"), Correction::new(9..12, "the")]);
    let pipeline = CorrectionPipeline::proofbird_only(grammar);
    pipeline.dictionary().replace(["TEH2".to_owned()]);
    let mut core = Core::new(adapter.clone(), pipeline, FakeClock::default());

    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    let mut run = pin!(core.run(inbox, |_| {}));
    assert!(run.as_mut().now_or_never().is_none());

    assert_eq!(
        adapter.field_text().as_deref(),
        Some("teh2 and the"),
        "the entry is kept whole; an unlisted `teh` is still fixed"
    );
}

#[test]
fn only_entries_the_matcher_can_protect_whole_are_accepted() {
    for word in ["teh2", "k8s", "well-known", "O'Brien", "Éditeur", "2fa"] {
        assert!(gram_core::is_protectable_word(word), "{word}");
    }
    for word in [
        "",
        "c++",
        "node.js",
        "a_b",
        "two words",
        "-lead",
        "trail-",
        "a--b",
    ] {
        assert!(!gram_core::is_protectable_word(word), "{word}");
    }
}
