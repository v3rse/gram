#[path = "support/correction_score.rs"]
mod correction_score;

use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};

use futures::{TryStreamExt, executor::block_on};
use gram_core::{Correction, CorrectionPipeline, Corrector, engines::proofbird::Proofbird};
use gram_spelling::SpellingCorrector;
use serde_json::Value;

use correction_score::{
    EverydayItem, EverydayKind, EverydayReport, ItemOutcome, parse_everyday, score_everyday_item,
};

const EVERYDAY_FIXTURE: &str = include_str!("fixtures/corrections/everyday.json");

const EXISTING_CORRECTION_FIXTURES: [(&str, &str); 8] = [
    ("chat.json", include_str!("fixtures/corrections/chat.json")),
    (
        "clean.json",
        include_str!("fixtures/corrections/clean.json"),
    ),
    (
        "dependent.json",
        include_str!("fixtures/corrections/dependent.json"),
    ),
    (
        "email.json",
        include_str!("fixtures/corrections/email.json"),
    ),
    ("long.json", include_str!("fixtures/corrections/long.json")),
    (
        "probe.json",
        include_str!("fixtures/corrections/probe.json"),
    ),
    (
        "protected.json",
        include_str!("fixtures/corrections/protected.json"),
    ),
    (
        "traps.json",
        include_str!("fixtures/corrections/traps.json"),
    ),
];

const EXISTING_TYPO_FIXTURES: [&str; 5] = [
    include_str!("fixtures/typos.txt"),
    include_str!("fixtures/heldout.txt"),
    include_str!("fixtures/heldout-2.txt"),
    include_str!("fixtures/heldout-3.txt"),
    include_str!("fixtures/heldout-4.txt"),
];

fn normalize_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn apply_edits(corrector: &impl Corrector, input: &str) -> (String, Duration) {
    let start = Instant::now();
    let mut edits: Vec<Correction> = block_on(corrector.correct(input).try_collect()).unwrap();
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut output = input.to_owned();
    for edit in edits.into_iter().rev() {
        output.replace_range(edit.range, &edit.replacement);
    }
    (output, start.elapsed())
}

#[test]
fn everyday_fixture_has_clean_labels_and_no_corpus_leakage() {
    let items = parse_everyday(EVERYDAY_FIXTURE);
    let errors: Vec<_> = items
        .iter()
        .filter(|item| item.kind == EverydayKind::Error)
        .collect();
    let controls: Vec<_> = items
        .iter()
        .filter(|item| item.kind == EverydayKind::Control)
        .collect();
    assert!(
        errors.len() >= 40,
        "expected >= 40 error items, got {}",
        errors.len()
    );
    assert!(
        controls.len() >= 30,
        "expected >= 30 clean control items, got {}",
        controls.len()
    );

    assert!(items.iter().any(|item| item.category == "were_where"));
    assert!(
        items
            .iter()
            .any(|item| item.category == "were_where_control")
    );
    assert!(
        items
            .iter()
            .any(|item| item.category == "meaning_change_control")
    );

    let mut seen_ids = HashSet::new();
    let mut seen_inputs = HashSet::new();
    for item in &items {
        assert!(
            seen_ids.insert(item.id.as_str()),
            "duplicate id {}",
            item.id
        );
        assert!(
            seen_inputs.insert(normalize_text(&item.input)),
            "duplicate input in {}",
            item.id
        );
        assert!(!item.input.trim().is_empty(), "empty input in {}", item.id);
        assert!(!item.accept.is_empty(), "empty accept list in {}", item.id);
        let unique_accept: HashSet<_> = item.accept.iter().collect();
        assert_eq!(
            unique_accept.len(),
            item.accept.len(),
            "duplicate accept variants in {}",
            item.id
        );
        match item.kind {
            EverydayKind::Control => {
                assert_eq!(
                    item.accept,
                    vec![item.input.clone()],
                    "control {} must accept only its unchanged input",
                    item.id
                );
            }
            EverydayKind::Error => {
                assert!(
                    !item.accept.iter().any(|candidate| candidate == &item.input),
                    "error {} lists its unchanged input as accepted",
                    item.id
                );
            }
        }
    }

    // Ensure no sentence overlap with existing correction or spelling fixtures.
    let mut existing = HashSet::new();
    for (name, raw) in EXISTING_CORRECTION_FIXTURES {
        let value: Value = serde_json::from_str(raw).unwrap();
        let mut extracted = 0usize;
        for entry in value.as_array().unwrap() {
            if let Some(text) = entry.as_str() {
                existing.insert(normalize_text(text));
                extracted += 1;
            } else {
                if let Some(input) = entry["input"].as_str() {
                    existing.insert(normalize_text(input));
                    extracted += 1;
                }
                if let Some(reference) = entry["reference"].as_str() {
                    existing.insert(normalize_text(reference));
                    extracted += 1;
                }
                for candidate in entry["accept"].as_array().into_iter().flatten() {
                    if let Some(text) = candidate.as_str() {
                        existing.insert(normalize_text(text));
                        extracted += 1;
                    }
                }
            }
        }
        assert!(extracted > 0, "failed to extract entries from {name}");
    }
    for fixture in EXISTING_TYPO_FIXTURES {
        for line in fixture.lines() {
            existing.insert(normalize_text(line));
        }
    }
    for item in &items {
        assert!(
            !existing.contains(&normalize_text(&item.input)),
            "everyday item {} overlaps with existing fixture",
            item.id
        );
    }
}

#[test]
fn everyday_scorer_handles_exact_missed_partial_and_extra_edits() {
    let multi_accept = EverydayItem {
        id: "e1".into(),
        kind: EverydayKind::Error,
        category: "confusables".into(),
        input: "They could of left early.".into(),
        accept: vec![
            "They could have left early.".into(),
            "They could've left early.".into(),
        ],
    };
    assert_eq!(
        score_everyday_item(&multi_accept, "They could've left early."),
        ItemOutcome::ExactMatch
    );
    assert_eq!(
        score_everyday_item(&multi_accept, "They could of left early."),
        ItemOutcome::Missed
    );

    let multi_error = EverydayItem {
        id: "e2".into(),
        kind: EverydayKind::Error,
        category: "everyday_mixed".into(),
        input: "We recieved the note, and two names was wrong.".into(),
        accept: vec!["We received the note, and two names were wrong.".into()],
    };
    assert_eq!(
        score_everyday_item(
            &multi_error,
            "We received the note, and two names was wrong."
        ),
        ItemOutcome::WrongOrExtra {
            matched_edits: 1,
            missed_edits: 1,
            extra_edits: 0,
        }
    );

    let were_error = EverydayItem {
        id: "e3".into(),
        kind: EverydayKind::Error,
        category: "were_where".into(),
        input: "Were are we meeting today?".into(),
        accept: vec!["Where are we meeting today?".into()],
    };
    assert_eq!(
        score_everyday_item(&were_error, "Where are we meeting, today?"),
        ItemOutcome::WrongOrExtra {
            matched_edits: 1,
            missed_edits: 0,
            extra_edits: 1,
        }
    );

    let meaning_control = EverydayItem {
        id: "c1".into(),
        kind: EverydayKind::Control,
        category: "were_where_control".into(),
        input: "Were you waiting outside?".into(),
        accept: vec!["Were you waiting outside?".into()],
    };
    assert_eq!(
        score_everyday_item(&meaning_control, "Were you waiting outside?"),
        ItemOutcome::ExactMatch
    );
    assert_eq!(
        score_everyday_item(&meaning_control, "Where you waiting outside?"),
        ItemOutcome::ControlChanged { extra_edits: 1 }
    );

    let mut report = EverydayReport::default();
    report.record(&multi_accept, "They could've left early.", false);
    report.record(&multi_accept, "They could of left early.", true);
    report.record(
        &multi_error,
        "We received the note, and two names was wrong.",
        false,
    );
    report.record(&were_error, "Where are we meeting, today?", false);
    report.record(&meaning_control, "Were you waiting outside?", false);
    report.record(&meaning_control, "Where you waiting outside?", false);
    report.record(&meaning_control, "Were you waiting outside?", true);

    assert_eq!(report.errors_total, 4);
    assert_eq!(report.errors_exact_fixed, 1);
    assert_eq!(report.errors_missed_all, 1);
    assert_eq!(report.errors_partial, 1);
    assert_eq!(report.errors_wrong_or_extra, 1);
    assert_eq!(report.target_edits_matched, 3);
    assert_eq!(report.target_edits_missed, 2);
    assert_eq!(report.error_extra_edits, 1);
    assert_eq!(report.controls_total, 3);
    assert_eq!(report.controls_unchanged, 2);
    assert_eq!(report.controls_changed, 1);
    assert_eq!(report.control_extra_edits, 1);
    assert_eq!(report.errors_rejected, 1);
    assert_eq!(report.controls_rejected, 1);
    assert_eq!(report.rejected, 2);
}

#[test]
fn seeded_corpus_scorer_accepts_both_collective_agreement_variants() {
    let email3 =
        serde_json::from_str::<Vec<Value>>(include_str!("fixtures/corrections/email.json"))
            .unwrap()
            .into_iter()
            .find(|row| row["id"] == "email-3")
            .unwrap();
    let input = email3["input"].as_str().unwrap();
    let mut fixed_both = correction_score::Score::default();
    fixed_both.record_sample(&email3, email3["reference"].as_str().unwrap());
    assert_eq!(
        (fixed_both.fixed, fixed_both.missed, fixed_both.wrong),
        (2, 0, 0)
    );

    let kept_collective = input.replace("a afternoon", "an afternoon");
    let mut kept_one = correction_score::Score::default();
    kept_one.record_sample(&email3, &kept_collective);
    assert_eq!((kept_one.fixed, kept_one.missed, kept_one.wrong), (1, 0, 0));
}

#[test]
fn spelling_engine_leaves_everyday_clean_controls_untouched_and_records_misses() {
    let items = parse_everyday(EVERYDAY_FIXTURE);
    let spelling = SpellingCorrector::new();
    let mut report = EverydayReport::default();

    for item in &items {
        let (output, _) = apply_edits(&spelling, &item.input);
        report.record(item, &output, false);
    }

    // Spelling-only engine must never alter any clean control (including meaning changes).
    assert_eq!(
        report.controls_changed, 0,
        "spelling engine changed clean controls: {:#?}",
        report.notes
    );
    assert_eq!(report.control_extra_edits, 0);
    // Non-contextual spelling errors are fixed while contextual homophones are missed.
    assert!(report.errors_exact_fixed >= 1);
    assert!(report.errors_missed_all > 0);
}

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn composed_stack_everyday_benchmark() {
    let threads = std::env::var("GRAM_PROOFBIRD_THREADS")
        .map_or(6, |value| value.parse::<usize>().unwrap().max(2));
    let model =
        PathBuf::from(std::env::var_os("GRAM_PROOFBIRD_DIR").expect("prepare Proofbird assets"));
    let runtime = PathBuf::from(
        std::env::var_os("GRAM_ONNX_RUNTIME").expect("set the ONNX Runtime library path"),
    );

    let load_start = Instant::now();
    let pipeline = CorrectionPipeline::new(
        Proofbird::load(&model, &runtime, threads).unwrap(),
        SpellingCorrector::new(),
    );
    let load_ms = load_start.elapsed().as_secs_f64() * 1_000.0;

    let filter = std::env::var("GRAM_BENCH_FILTER").ok();
    let items: Vec<_> = parse_everyday(EVERYDAY_FIXTURE)
        .into_iter()
        .filter(|item| {
            filter
                .as_deref()
                .is_none_or(|needle| item.id.contains(needle) || item.category.contains(needle))
        })
        .collect();
    assert!(!items.is_empty(), "GRAM_BENCH_FILTER matched no items");

    let mut report = EverydayReport::default();
    let mut warm_latencies = Vec::new();
    let mut cold_ms = None;

    for (index, item) in items.iter().enumerate() {
        let (output, elapsed) = apply_edits(&pipeline, &item.input);
        let ms = elapsed.as_secs_f64() * 1_000.0;
        if index == 0 {
            cold_ms = Some(ms);
        } else {
            warm_latencies.push(ms);
        }
        report.record(item, &output, false);
    }

    report.print_summary("Composed (Proofbird + Harper spelling) everyday");
    println!(
        "load {:.1} ms; first check {:.1} ms",
        load_ms,
        cold_ms.unwrap_or(0.0)
    );
    if !warm_latencies.is_empty() {
        warm_latencies.sort_by(f64::total_cmp);
        let n = warm_latencies.len();
        let p50 = (warm_latencies[(n - 1) / 2] + warm_latencies[n / 2]) / 2.0;
        let p95 = warm_latencies[(n * 95).div_ceil(100) - 1];
        println!("warm everyday items ({n}): p50 {p50:.1} ms, p95 {p95:.1} ms");
    }
}
