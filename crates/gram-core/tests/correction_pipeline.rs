use std::{
    task::{Context, Waker},
    time::Duration,
};

use futures::{TryStreamExt, executor::block_on};
use gram_core::{
    Correction, CorrectionError, CorrectionPipeline, Corrector,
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
        "    another_code()\n\nThey was ready."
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
fn guarded_proposals_do_not_reserve_their_ranges() {
    let grammar = FakeCorrector::new(vec![Correction::new(0..10, "replace both")]);
    let spelling = FakeCorrector::new(vec![Correction::new(4..10, "letter")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let corrections: Vec<_> = block_on(pipeline.correct("Ada lettar").try_collect()).unwrap();
    assert_eq!(corrections, vec![Correction::new(4..10, "letter")]);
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
