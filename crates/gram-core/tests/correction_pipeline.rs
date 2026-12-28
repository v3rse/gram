use std::{
    task::{Context, Waker},
    time::Duration,
};

use futures::{TryStreamExt, executor::block_on};
use gram_core::{
    Correction, CorrectionPipeline, Corrector, apply_corrections_to_text,
    testing::{FakeClock, FakeCorrector, TimedCorrection},
};

#[test]
fn drops_whole_corrections_touching_protected_text() {
    let text = concat!(
        "Renée Okafor and Ada sent 2.14.0 to https://example.com/a?b=1 and www.example.org.\n",
        "Email dev+notes@example.com. Run `cargo chekc` and keep **draft mode**.\n",
        "Use [March notes](https://example.net), GramWord and gramword.\n",
        "# teh heading\n\n~~~rust\nlet count = 42;\n~~~\n",
        "    another_code()\n\nThey was ready. See \u{fffc}."
    );
    let span = |word: &str| {
        let start = text.find(word).unwrap();
        start..start + word.len()
    };
    let protected = [
        "Okafor and",
        "Ada",
        "2.14",
        "a?b",
        "www.example",
        "notes@example",
        "chekc",
        "draft",
        "March notes",
        "GramWord",
        "gramword",
        "#",
        "count",
        "another_code",
        "\u{fffc}",
    ];
    let mut changes: Vec<_> = protected
        .into_iter()
        .map(|part| Correction::new(span(part), "changed"))
        .collect();
    let in_name = span("Renée").start + 1;
    changes.push(Correction::new(in_name..in_name, "X"));
    changes.push(Correction::new(span("teh"), "The"));
    changes.push(Correction::new(span("was"), "were"));

    let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new(changes))
        .with_dictionary(["GramWord".to_owned()]);
    let corrections: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(
        corrections,
        vec![
            Correction::new(span("teh"), "The"),
            Correction::new(span("was"), "were")
        ]
    );
}

#[test]
fn spelling_protects_literals() {
    for (literal, fragment) in [
        ("PATH=/opt/teh/bin:/usr/bin", "teh"),
        ("(./café/teh),", "teh"),
        ("“~/cafe\u{301}/teh”", "teh"),
        ("[../teh]", "teh"),
        ("src/teh/file", "teh"),
        ("config/teh.toml", "teh"),
        (r"c:\Users\teh\bin", "teh"),
        (r#"root="/opt/teh folder/bin""#, "folder"),
        (r#""/opt/teh folder/bin""#, "folder"),
        (r"/opt/teh\ folder/bin", "folder"),
        ("export mode=teh", "teh"),
        ("./tool --teh", "teh"),
        ("./tool --mode=teh", "teh"),
        ("`cargo chekc`", "chekc"),
        ("$ npm run testr", "testr"),
        ("(https://example.com/teh?a=1),", "teh"),
    ] {
        let text = format!("I sent teh file.\n{literal}");
        let start = text.rfind(fragment).unwrap();
        let literal_edit = Correction::new(start..start + fragment.len(), "changed");
        let prose_edit = Correction::new(7..10, "the");
        let proposals = [literal_edit, prose_edit.clone()];
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new(proposals));
        let edits: Vec<_> = block_on(pipeline.correct(&text).try_collect()).unwrap();
        assert_eq!(
            edits.as_slice(),
            std::slice::from_ref(&prose_edit),
            "{literal}"
        );
        let fix = apply_corrections_to_text(&text, edits).unwrap().unwrap();
        assert_eq!(fix.text, format!("I sent the file.\n{literal}"));
        assert_eq!(fix.undo.apply(&fix.text).unwrap(), text);
    }
}

#[test]
fn spelling_corrects_prose_near_literal_like_punctuation() {
    for text in [
        "I sent teh file.",
        "Use teh / other option.",
        "Pick teh/other option.",
        "Use teh = label.",
        "This says teh—really.",
        "Use /opt/bin, teh next file.",
    ] {
        let start = text.find("teh").unwrap();
        let typo = Correction::new(start..start + 3, "the");
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([typo.clone()]));
        let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
        assert_eq!(edits, [typo], "{text}");
    }
}

#[test]
fn adjacent_corrections_remain_separate() {
    let spelling = FakeCorrector::new([
        Correction::new(0..1, "an"),
        Correction::new(1..2, " "),
        Correction::new(0..2, "a"),
    ]);
    let pipeline = CorrectionPipeline::spelling_only(spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("a-").try_collect()).unwrap();
    assert_eq!(
        corrections,
        vec![Correction::new(0..1, "an"), Correction::new(1..2, " ")]
    );
}

#[test]
fn dropping_the_pipeline_stream_drops_the_active_engine_stream() {
    let spelling = FakeCorrector::scripted(
        FakeClock::default(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..4, "more")),
        }],
    );
    let pipeline = CorrectionPipeline::spelling_only(spelling.clone());
    let mut edits = pipeline.correct("some text");
    assert!(
        edits
            .as_mut()
            .poll_next(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(edits);
    assert!(spelling.requests()[0].cancelled);
}

#[test]
fn protects_markdown_syntax_and_all_parts_of_structured_literals() {
    let text = concat!(
        "Ludwig van Beethoven sent mailto:o'neill@example.com.\n",
        "The temperature was −€12.30 and the ratio was 1e-10.\n",
        "See https://example.com/query?term=go!\n",
        "# Fix teh heading ##\n"
    );
    let span = |word: &str| {
        let start = text.find(word).unwrap();
        start..start + word.len()
    };
    let spelling = FakeCorrector::new(
        ["van", "mailto:", "o'", "−€", "e-", "!", "##", "teh"]
            .map(|part| Correction::new(span(part), "the"))
            .to_vec(),
    );
    let pipeline = CorrectionPipeline::spelling_only(spelling);
    let corrections: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(span("teh"), "the")]);
}

#[test]
fn sentence_initial_spelling_fix_passes_while_dictionary_and_names_stay_protected() {
    let spelling = FakeCorrector::new(vec![
        Correction::new(0..3, "The"),
        Correction::new(14..21, "Changed"),
    ]);
    let pipeline = CorrectionPipeline::spelling_only(spelling);
    let corrections: Vec<_> =
        block_on(pipeline.correct("Teh people saw Okafor.").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(0..3, "The")]);

    // Adding `teh` to the user Dictionary hard-protects `Teh` even at sentence start.
    pipeline.dictionary().replace(["teh".to_owned()]);
    let blocked: Vec<_> =
        block_on(pipeline.correct("Teh people saw Okafor.").try_collect()).unwrap();
    assert_eq!(blocked, vec![]);
}

#[test]
fn spelling_only_pipeline_respects_dictionary_changes() {
    use gram_core::{PRACTICE_FIXED, PRACTICE_TEXT, fix_text, platform::PlatformError};

    let spelling = FakeCorrector::new([
        Correction::new(5..8, "the"),
        Correction::new(13..19, "running"),
    ]);
    let pipeline = CorrectionPipeline::spelling_only(spelling).with_dictionary(["teh".into()]);

    let fixed = block_on(fix_text(&pipeline, &FakeClock::default(), PRACTICE_TEXT))
        .unwrap()
        .expect("spelling-only pipeline should produce the remaining fix");
    assert_eq!(fixed.text, "Keep teh dog running today.");
    assert_eq!(fixed.undo.apply(&fixed.text), Ok(PRACTICE_TEXT.to_owned()));

    pipeline.dictionary().replace(std::iter::empty());
    let full = block_on(fix_text(&pipeline, &FakeClock::default(), PRACTICE_TEXT))
        .unwrap()
        .expect("both fixes apply when unprotected");
    assert_eq!(full.text, PRACTICE_FIXED);
    assert_eq!(full.changes.len(), 2);
    assert_eq!(full.undo.apply(&full.text), Ok(PRACTICE_TEXT.to_owned()));
    assert_eq!(
        full.undo.apply("Keep the dog running tonight."),
        Err(PlatformError::Changed)
    );
}
