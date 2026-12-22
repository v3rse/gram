use std::{
    task::{Context, Waker},
    time::Duration,
};

use futures::{TryStreamExt, executor::block_on};
use gram_core::{
    Correction, CorrectionError, CorrectionPipeline, Corrector, apply_corrections_to_text,
    testing::{FakeClock, FakeCorrector, TimedCorrection},
};

#[test]
fn proofbird_wins_touching_cross_engine_corrections() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "were")]);
    let spelling = FakeCorrector::new(vec![
        Correction::new(0..3, "were"),
        Correction::new(3..3, "!"),
        Correction::new(4..8, "ready"),
    ]);
    let pipeline = CorrectionPipeline::new(grammar.clone(), spelling.clone());
    let corrections: Vec<_> = block_on(pipeline.correct("was redy").try_collect()).unwrap();
    assert_eq!(grammar.requests()[0].text, "was redy");
    assert_eq!(spelling.requests()[0].text, "was redy");
    assert_eq!(
        corrections,
        vec![
            Correction::new(0..3, "were"),
            Correction::new(4..8, "ready")
        ]
    );
}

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

    let pipeline = CorrectionPipeline::new(FakeCorrector::new(changes), FakeCorrector::new([]))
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
fn fast_protects_literals_in_both_first_passes() {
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
        for pipeline in [
            CorrectionPipeline::proofbird_only(FakeCorrector::new(proposals.clone())),
            CorrectionPipeline::spelling_only(FakeCorrector::new(proposals)),
        ] {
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
}

#[test]
fn fast_still_corrects_prose_near_literal_like_punctuation() {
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
fn fast_followup_protects_original_literal_after_spelling_shifts_offsets() {
    struct FollowupGrammar;

    impl Corrector for FollowupGrammar {
        fn correct<'a>(&'a self, text: &'a str) -> gram_core::CorrectionStream<'a> {
            let edit = text.contains("received").then(|| {
                let start = text.find("/opt/teh").unwrap() + "/opt/".len();
                Correction::new(start..start + 3, "the")
            });
            Box::pin(futures::stream::iter(edit.map(Ok)))
        }
    }

    let text = "I recieved the file at /opt/teh/bin.";
    let typo = Correction::new(2..10, "received");
    let pipeline = CorrectionPipeline::new(FollowupGrammar, FakeCorrector::new([typo.clone()]));
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(edits, [typo]);
}

#[test]
fn guarded_proposals_do_not_reserve_their_ranges() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..10, "replace both")]);
    let spelling = FakeCorrector::new(vec![Correction::new(4..10, "letter")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("Ada lettar").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(4..10, "letter")]);
}

#[test]
fn proofbird_followup_cannot_change_final_too_after_spelling() {
    struct FollowupGrammar;

    impl Corrector for FollowupGrammar {
        fn correct<'a>(&'a self, text: &'a str) -> gram_core::CorrectionStream<'a> {
            let edit = text.contains("guests").then(|| {
                let start = text.find("too").unwrap();
                Correction::new(start..start + 3, "to")
            });
            Box::pin(futures::stream::iter(edit.map(Ok)))
        }
    }

    for input in [
        "The guets came too.",
        "The guets came too[1].",
        "The guets came too.[1]",
    ] {
        let typo = Correction::new(4..9, "guests");
        let pipeline = CorrectionPipeline::new(FollowupGrammar, FakeCorrector::new([typo.clone()]));
        let edits: Vec<_> = block_on(pipeline.correct(input).try_collect()).unwrap();
        assert_eq!(edits, [typo], "{input}");
    }
}

#[test]
fn proofbird_followup_keeps_the_context_before_a_title() {
    struct FollowupGrammar;

    impl Corrector for FollowupGrammar {
        fn correct<'a>(&'a self, text: &'a str) -> gram_core::CorrectionStream<'a> {
            let edit = (text == "Did Dr. Wren sent the forms?").then(|| {
                let start = text.find("sent").unwrap();
                Correction::new(start..start + 4, "send")
            });
            Box::pin(futures::stream::iter(edit.map(Ok)))
        }
    }

    let text = "Did Dr. Wren sent teh forms? Please wait.";
    let start = text.find("teh").unwrap();
    let spelling = Correction::new(start..start + 3, "the");
    let pipeline = CorrectionPipeline::new(FollowupGrammar, FakeCorrector::new([spelling.clone()]));
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();

    let start = text.find("sent").unwrap();
    assert_eq!(edits, [spelling, Correction::new(start..start + 4, "send")]);
}

#[test]
fn adjacent_corrections_from_proofbird_remain_separate() {
    let grammar = FakeCorrector::new(vec![
        Correction::new(0..1, "an"),
        Correction::new(1..2, " "),
    ]);
    let spelling = FakeCorrector::new(vec![Correction::new(0..2, "a")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("a-").try_collect()).unwrap();
    assert_eq!(
        corrections,
        vec![Correction::new(0..1, "an"), Correction::new(1..2, " ")]
    );
}

#[test]
fn dropping_the_pipeline_stream_drops_the_active_engine_stream() {
    let grammar = FakeCorrector::scripted(
        FakeClock::default(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..4, "more")),
        }],
    );
    let pipeline = CorrectionPipeline::proofbird_only(grammar.clone());
    let mut edits = pipeline.correct("some text");
    assert!(
        edits
            .as_mut()
            .poll_next(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(edits);
    assert!(grammar.requests()[0].cancelled);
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
    let grammar = FakeCorrector::new(
        ["van", "mailto:", "o'", "−€", "e-", "!", "##", "teh"]
            .map(|part| Correction::new(span(part), "the"))
            .to_vec(),
    );
    let pipeline = CorrectionPipeline::proofbird_only(grammar);
    let corrections: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(span("teh"), "the")]);
}

#[test]
fn an_unavailable_pipeline_fails_correction_requests_with_unavailable() {
    let pipeline = CorrectionPipeline::unavailable();
    let results: Vec<_> = block_on(futures::StreamExt::collect::<Vec<_>>(
        pipeline.correct("teh dog"),
    ));
    assert_eq!(results, vec![Err(CorrectionError::Unavailable)]);
}

#[test]
fn proofbird_case_only_edit_merges_with_spelling_fix() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "Teh")]);
    let spelling = FakeCorrector::new(vec![
        Correction::new(0..3, "the"),
        Correction::new(12..19, "receive"),
    ]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> =
        block_on(pipeline.correct("teh dog and recieve it").try_collect()).unwrap();
    assert_eq!(
        corrections,
        vec![
            Correction::new(0..3, "The"),
            Correction::new(12..19, "receive"),
        ]
    );
}

#[test]
fn proofbird_case_only_edit_still_applies_without_spelling_conflict() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "The")]);
    let spelling = FakeCorrector::new(vec![Correction::new(12..19, "receive")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> =
        block_on(pipeline.correct("the dog and recieve it").try_collect()).unwrap();
    assert_eq!(
        corrections,
        vec![
            Correction::new(12..19, "receive"),
            Correction::new(0..3, "The"),
        ]
    );
}

#[test]
fn proofbird_case_only_edit_yields_to_overlapping_spelling_fix() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "Teh")]);
    let spelling = FakeCorrector::new(vec![Correction::new(0..5, "there")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("tehre").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(0..5, "there")]);
}

#[test]
fn proofbird_all_caps_case_only_edit_merges_with_spelling_fix() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "TEH")]);
    let spelling = FakeCorrector::new(vec![Correction::new(0..3, "the")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("teh dog").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(0..3, "THE")]);
}

#[test]
fn touching_spelling_edit_yields_to_deferred_proofbird_case_edit() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "The")]);
    let spelling = FakeCorrector::new(vec![Correction::new(3..3, ",")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("the dog").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(0..3, "The")]);
}

#[test]
fn proofbird_only_pipeline_emits_case_only_edit_directly() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "The")]);
    let pipeline = CorrectionPipeline::proofbird_only(grammar);
    let corrections: Vec<_> = block_on(pipeline.correct("the dog").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(0..3, "The")]);
}

#[test]
fn protected_spelling_edit_does_not_drop_deferred_proofbird_case_edit() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..3, "The")]);
    // Spelling proposes a wider span covering protected inline code (`code`), so it is rejected
    // by the protected-span guard; Proofbird's deferred case edit on `the` must still apply.
    let spelling = FakeCorrector::new(vec![Correction::new(0..10, "they code")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("the `code`").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(0..3, "The")]);
}

#[test]
fn sentence_initial_spelling_fix_passes_while_dictionary_and_names_stay_protected() {
    let grammar = FakeCorrector::new(vec![
        Correction::new(0..3, "The"),
        Correction::new(14..21, "Changed"),
    ]);
    let spelling = FakeCorrector::new(vec![
        Correction::new(0..3, "The"),
        Correction::new(14..21, "Changed"),
    ]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    // Standalone sentence-initial `Teh` is eligible for spelling (not Proofbird),
    // while mid-sentence `Okafor` stays hard-protected from both engines.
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
fn followup_proofbird_pass_projects_utf8_offsets_and_respects_guards() {
    use futures::stream;
    use gram_core::CorrectionStream;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct TwoPassGrammar(AtomicUsize);
    impl Corrector for TwoPassGrammar {
        fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
            let pass = self.0.fetch_add(1, Ordering::SeqCst);
            let edits = if pass == 0 {
                // First pass on raw text sees the misspelling and misses `their`.
                Vec::new()
            } else {
                // Follow-up pass sees spelling-fixed text ("élan every time their working").
                assert_eq!(text, "élan every time their working");
                let their = text.find("their").unwrap();
                let every = text.find("every").unwrap();
                vec![
                    // Touches an already-applied spelling edit: must be ignored.
                    Correction::new(every..every + 5, "each"),
                    // Untouched span after length-changing spelling fix: must project back!
                    Correction::new(their..their + 5, "they're"),
                ]
            };
            Box::pin(stream::iter(edits.into_iter().map(Ok)))
        }
    }

    let input = "élan eveytime their working";
    let eveytime = input.find("eveytime").unwrap();
    let their = input.find("their").unwrap();
    let grammar = Arc::new(TwoPassGrammar(AtomicUsize::new(0)));
    let spelling = FakeCorrector::new(vec![Correction::new(eveytime..eveytime + 8, "every time")]);
    let pipeline = CorrectionPipeline::new(TwoPassWrapper(grammar.clone()), spelling);
    let corrections: Vec<_> = block_on(pipeline.correct(input).try_collect()).unwrap();
    assert_eq!(grammar.0.load(Ordering::SeqCst), 2);
    assert_eq!(
        corrections,
        vec![
            Correction::new(eveytime..eveytime + 8, "every time"),
            Correction::new(their..their + 5, "they're"),
        ]
    );

    struct TwoPassWrapper(Arc<TwoPassGrammar>);
    impl Corrector for TwoPassWrapper {
        fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
            self.0.correct(text)
        }
    }
}

#[test]
fn dropping_pipeline_during_followup_cancels_the_followup_stream() {
    use futures::stream;
    use gram_core::CorrectionStream;

    struct CancelCheckGrammar {
        first_done: std::sync::atomic::AtomicBool,
        second: FakeCorrector,
    }
    impl Corrector for CancelCheckGrammar {
        fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
            if !self
                .first_done
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                Box::pin(stream::empty())
            } else {
                self.second.correct(text)
            }
        }
    }

    let second = FakeCorrector::scripted(
        FakeClock::default(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..3, "The")),
        }],
    );
    let grammar = CancelCheckGrammar {
        first_done: std::sync::atomic::AtomicBool::new(false),
        second: second.clone(),
    };
    let spelling = FakeCorrector::new(vec![Correction::new(0..3, "the")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let mut edits = pipeline.correct("teh dog");
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    // First poll yields the spelling edit.
    assert!(matches!(
        edits.as_mut().poll_next(&mut cx),
        std::task::Poll::Ready(Some(Ok(_)))
    ));
    // Next poll enters FollowUp and waits on the scripted second pass.
    assert!(edits.as_mut().poll_next(&mut cx).is_pending());
    drop(edits);
    assert!(second.requests()[0].cancelled);
}

#[test]
fn followup_checks_only_dirty_sentences_and_survives_followup_errors() {
    use std::sync::{Arc, Mutex};

    use futures::stream;
    use gram_core::CorrectionStream;

    struct RecordingGrammar {
        seen: Arc<Mutex<Vec<String>>>,
        fail_followup: bool,
    }
    impl Corrector for RecordingGrammar {
        fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
            let mut seen = self.seen.lock().unwrap();
            let first = seen.is_empty();
            seen.push(text.to_owned());
            if first {
                Box::pin(stream::empty())
            } else if self.fail_followup {
                Box::pin(stream::iter([Err(CorrectionError::Unavailable)]))
            } else {
                let their = text.find("their").unwrap();
                Box::pin(stream::iter([Ok(Correction::new(
                    their..their + 5,
                    "they're",
                ))]))
            }
        }
    }

    let text = "Clean first sentence. Second eveytime their working. Clean third sentence.";
    let eveytime = text.find("eveytime").unwrap();
    let their = text.find("their").unwrap();

    // Only the dirty middle sentence is sent to the follow-up pass.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let pipeline = CorrectionPipeline::new(
        RecordingGrammar {
            seen: seen.clone(),
            fail_followup: false,
        },
        FakeCorrector::new(vec![Correction::new(eveytime..eveytime + 8, "every time")]),
    );
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(
        edits,
        vec![
            Correction::new(eveytime..eveytime + 8, "every time"),
            Correction::new(their..their + 5, "they're"),
        ]
    );
    let calls = seen.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1], "Second every time their working.");

    // A follow-up error does not fail already-emitted edits or panic if polled again.
    let seen_err = Arc::new(Mutex::new(Vec::new()));
    let failing = CorrectionPipeline::new(
        RecordingGrammar {
            seen: seen_err,
            fail_followup: true,
        },
        FakeCorrector::new(vec![Correction::new(eveytime..eveytime + 8, "every time")]),
    );
    let mut stream = failing.correct(text);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    assert_eq!(
        stream.as_mut().poll_next(&mut cx),
        std::task::Poll::Ready(Some(Ok(Correction::new(
            eveytime..eveytime + 8,
            "every time",
        ))))
    );
    assert_eq!(
        stream.as_mut().poll_next(&mut cx),
        std::task::Poll::Ready(None)
    );
    // Re-polling after completion must stay Ready(None), never panic.
    assert_eq!(
        stream.as_mut().poll_next(&mut cx),
        std::task::Poll::Ready(None)
    );
}

#[test]
fn spelling_only_pipeline_runs_with_protected_text_and_reports_unavailable_assets() {
    use gram_core::{PRACTICE_FIXED, PRACTICE_TEXT, fix_text, platform::PlatformError};

    let spelling = FakeCorrector::new([
        Correction::new(5..8, "the"),
        Correction::new(13..19, "running"),
    ]);
    let pipeline = CorrectionPipeline::spelling_only(spelling).with_dictionary(["teh".into()]);
    assert!(!pipeline.is_available());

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
