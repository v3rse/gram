use std::{
    path::PathBuf,
    task::{Context, Waker},
};

use futures::{TryStreamExt, executor::block_on};
use gram_core::{
    Correction, CorrectionPipeline, Corrector, apply_corrections_to_text,
    engines::proofbird::Proofbird,
};

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn proofbird_reports_independent_utf8_corrections_against_the_input() {
    let proofbird = load(2);
    // Drop a request with an ONNX run pending and then reuse the same session.
    let paragraph = format!("{}we was waiting", "there was another copy and ".repeat(30));
    let mut cancelled = proofbird.correct(&paragraph);
    assert!(
        cancelled
            .as_mut()
            .poll_next(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(cancelled);
    let input = "Renée is ready. We was waiting. My brother have two cats.";
    let was = input.find("was").unwrap();
    let have = input.find("have").unwrap();
    let edits: Vec<_> = block_on(proofbird.correct(input).try_collect()).unwrap();
    assert_eq!(
        edits,
        vec![
            Correction::new(was..was + 3, "were"),
            Correction::new(have..have + 4, "has"),
        ]
    );
}

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn fast_preserves_sentence_final_too_with_pinned_proofbird() {
    let pipeline = CorrectionPipeline::proofbird_only(load(2));
    for (input, expected) in [
        ("They came too.", "They came too."),
        ("I want too leave.", "I want to leave."),
        ("I would like to.", "I would like to."),
        ("It is too hot.", "It is too hot."),
        ("They came, too.", "They came, too."),
    ] {
        let edits = block_on(pipeline.correct(input).try_collect()).unwrap();
        let result = apply_corrections_to_text(input, edits).unwrap();
        assert_eq!(
            result.as_ref().map_or(input, |fix| fix.text.as_str()),
            expected,
            "{input}"
        );
    }
}

fn load(threads: usize) -> Proofbird {
    let model =
        PathBuf::from(std::env::var_os("GRAM_PROOFBIRD_DIR").expect("prepare Proofbird assets"));
    let runtime = PathBuf::from(
        std::env::var_os("GRAM_ONNX_RUNTIME").expect("set the ONNX Runtime library path"),
    );
    Proofbird::load(&model, &runtime, threads).unwrap()
}
