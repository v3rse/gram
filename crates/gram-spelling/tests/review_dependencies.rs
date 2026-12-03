//! Findings run for GRAM-35: do Corrections depend on each other?
//!
//! Review lets a user accept only some Corrections. For every text that has two to
//! `MAX_STEPS` steps, this applies each subset of steps, then asks two questions about
//! the result:
//!
//! 1. Does the Correction pipeline propose something that is not one of the steps still
//!    waiting? A proposal inside text the subset just wrote is "re-flagged" (the accepted
//!    Correction was itself doubtful). A proposal elsewhere is "dependent": the subset made
//!    a new error the pipeline can see.
//! 2. Does an article now disagree with the word after it (`a apple`) where the original
//!    text did not have that pair? The pipeline is blind to this case, so a small rule
//!    checks it.
//!
//! It runs twice: on the raw Corrections, and on `review_steps` (what Review shows).
//! The grouped run must find no new error. Output goes to stdout; the findings are kept in
//! `docs/review-dependencies.md`.
//!
//! Run (needs the pinned assets, see docs/correction-benchmark.md):
//! `cargo test --release -p gram-spelling --test review_dependencies -- --ignored --nocapture`

use std::{collections::HashSet, ops::Range, path::PathBuf};

use futures::{TryStreamExt, executor::block_on};
use gram_core::{
    Correction, CorrectionPipeline, Corrector, engines::proofbird::Proofbird, review_steps,
};
use gram_spelling::SpellingCorrector;
use serde_json::Value;

const MAX_STEPS: usize = 6;

const TEXTS: [&str; 4] = [
    include_str!("fixtures/corrections/chat.json"),
    include_str!("fixtures/corrections/email.json"),
    include_str!("fixtures/corrections/long.json"),
    include_str!("fixtures/corrections/probe.json"),
];
const DEPENDENT: &str = include_str!("fixtures/corrections/dependent.json");

fn corrections(pipeline: &CorrectionPipeline, text: &str) -> Vec<Correction> {
    let mut found: Vec<Correction> =
        block_on(pipeline.correct(text).try_collect()).expect("pipeline failed");
    found.retain(|edit| text.get(edit.range.clone()) != Some(&edit.replacement));
    found.sort_by_key(|edit| (edit.range.start, edit.range.end));
    found
}

struct Applied {
    text: String,
    /// Where each step sits in `text`: its new span if chosen, its old span moved if not.
    spans: Vec<Range<usize>>,
}

fn apply(text: &str, steps: &[Correction], chosen: &[usize]) -> Applied {
    let mut out = String::new();
    let mut cursor = 0;
    let mut spans = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        out.push_str(&text[cursor..step.range.start]);
        let start = out.len();
        if chosen.contains(&index) {
            out.push_str(&step.replacement);
        } else {
            out.push_str(&text[step.range.clone()]);
        }
        spans.push(start..out.len());
        cursor = step.range.end;
    }
    out.push_str(&text[cursor..]);
    Applied { text: out, spans }
}

fn load() -> CorrectionPipeline {
    let model = PathBuf::from(std::env::var_os("GRAM_PROOFBIRD_DIR").expect("prepare assets"));
    let runtime = PathBuf::from(std::env::var_os("GRAM_ONNX_RUNTIME").expect("set the runtime"));
    CorrectionPipeline::new(
        Proofbird::load(&model, &runtime, 6).unwrap(),
        SpellingCorrector::new(),
    )
}

fn describe(text: &str, edit: &Correction) -> String {
    format!("{:?}→{:?}", &text[edit.range.clone()], edit.replacement)
}

/// Pairs like ("a", "apple") where the article does not match the next word's first letter.
/// A rule of thumb with a few spoken-sound exceptions; good enough to compare two texts.
fn article_errors(text: &str) -> HashSet<(String, String)> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .collect();
    words
        .windows(2)
        .filter(|pair| {
            let next = &pair[1];
            let vowel = next.starts_with(['a', 'e', 'i', 'o', 'u'])
                && !["one", "once", "eu", "uni", "use", "usu", "uti"]
                    .iter()
                    .any(|silent| next.starts_with(silent));
            let silent_h = ["hour", "honest", "honor", "honour", "heir"]
                .iter()
                .any(|h| next.starts_with(h));
            match pair[0].as_str() {
                "a" => vowel || silent_h,
                "an" => !(vowel || silent_h) && !next.is_empty(),
                _ => false,
            }
        })
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .collect()
}

#[derive(Default)]
struct Tally {
    texts: usize,
    subsets: usize,
    reflagged: usize,
    dependent: usize,
    article: usize,
}

fn report(pipeline: &CorrectionPipeline, inputs: &[String], grouped: bool) -> Tally {
    let mut tally = Tally::default();
    for text in inputs {
        let all = corrections(pipeline, text);
        let steps = if grouped {
            review_steps(text, all).unwrap()
        } else {
            all
        };
        if steps.len() < 2 || steps.len() > MAX_STEPS {
            continue;
        }
        tally.texts += 1;
        let before_article = article_errors(text);
        let mut shown = false;
        for mask in 1..(1u32 << steps.len()) - 1 {
            let chosen: Vec<usize> = (0..steps.len()).filter(|i| mask >> i & 1 == 1).collect();
            let partial = apply(text, &steps, &chosen);
            let next = corrections(pipeline, &partial.text);
            tally.subsets += 1;
            let mut notes = Vec::new();
            // A waiting step is still on offer when the pipeline's Corrections inside its span
            // add up to the step's replacement. A merged step is several Corrections.
            let mut waiting = HashSet::new();
            for index in (0..steps.len()).filter(|i| !chosen.contains(i)) {
                let span = &partial.spans[index];
                let inside: Vec<usize> = (0..next.len())
                    .filter(|e| {
                        span.start <= next[*e].range.start && next[*e].range.end <= span.end
                    })
                    .collect();
                let mut text_in = String::new();
                let mut cursor = span.start;
                for e in &inside {
                    text_in.push_str(&partial.text[cursor..next[*e].range.start]);
                    text_in.push_str(&next[*e].replacement);
                    cursor = next[*e].range.end;
                }
                text_in.push_str(&partial.text[cursor..span.end]);
                if !inside.is_empty() && text_in == steps[index].replacement {
                    waiting.extend(inside);
                }
            }
            for (e, edit) in next.iter().enumerate() {
                if waiting.contains(&e) {
                    continue;
                }
                let inside_accepted = chosen.iter().any(|i| {
                    edit.range.start < partial.spans[*i].end
                        && partial.spans[*i].start < edit.range.end
                });
                if inside_accepted {
                    tally.reflagged += 1;
                    notes.push(format!("re-flagged {}", describe(&partial.text, edit)));
                } else {
                    tally.dependent += 1;
                    notes.push(format!("DEPENDENT {}", describe(&partial.text, edit)));
                }
            }
            let new_article: Vec<_> = article_errors(&partial.text)
                .difference(&before_article)
                .cloned()
                .collect();
            tally.article += new_article.len();
            for pair in &new_article {
                notes.push(format!("NEW ARTICLE ERROR {pair:?}"));
            }
            if notes.is_empty() {
                continue;
            }
            if !shown {
                shown = true;
                let list: Vec<String> = steps.iter().map(|step| describe(text, step)).collect();
                println!("\nTEXT {text:?}\n  steps: {}", list.join(" | "));
            }
            let accepted: Vec<String> = chosen.iter().map(|i| describe(text, &steps[*i])).collect();
            println!(
                "  accept [{}] → {:?}\n    {}",
                accepted.join(" | "),
                partial.text,
                notes.join("; ")
            );
        }
    }
    tally
}

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn report_subset_acceptance_on_real_examples() {
    let pipeline = load();
    let mut inputs: Vec<String> = serde_json::from_str(DEPENDENT).unwrap();
    for fixture in TEXTS {
        for sample in serde_json::from_str::<Vec<Value>>(fixture).unwrap() {
            inputs.push(sample["input"].as_str().unwrap().to_owned());
        }
    }

    println!("\n=== Raw Corrections, each accepted alone ===");
    let raw = report(&pipeline, &inputs, false);
    println!("\n=== Review steps (what the card shows) ===");
    let grouped = report(&pipeline, &inputs, true);
    for (name, tally) in [("raw", &raw), ("steps", &grouped)] {
        println!(
            "\n{name}: {} texts with 2..={MAX_STEPS}, {} subsets, {} dependent proposals, {} new article errors, {} re-flagged accepted fixes",
            tally.texts, tally.subsets, tally.dependent, tally.article, tally.reflagged
        );
    }
    assert_eq!(
        grouped.dependent, 0,
        "a subset of steps left a new proposal"
    );
    assert_eq!(
        grouped.article, 0,
        "a subset of steps left a new article error"
    );
}
