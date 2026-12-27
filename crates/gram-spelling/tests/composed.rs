#[path = "support/correction_score.rs"]
mod correction_score;

use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

use futures::{TryStreamExt, executor::block_on};
use gram_core::{
    Correction, CorrectionPipeline, Corrector, apply_corrections_to_text,
    engines::proofbird::Proofbird, review_steps,
};
use gram_spelling::SpellingCorrector;
use serde_json::Value;
use std::path::PathBuf;

use correction_score::Score;

const CORPUS: [&str; 5] = [
    include_str!("fixtures/corrections/chat.json"),
    include_str!("fixtures/corrections/clean.json"),
    include_str!("fixtures/corrections/email.json"),
    include_str!("fixtures/corrections/long.json"),
    include_str!("fixtures/corrections/protected.json"),
];

/// Seeded errors the composed stack (Proofbird plus Harper spelling) must fix.
const FIXED_FLOOR: usize = 23;
/// Clean traps the stack may change; the 30 traps are text that needs no edit.
const TRAPS_CEILING: usize = 1;

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn composed_stack_meets_the_corpus_floor_and_latency_budget() {
    let threads = std::env::var("GRAM_PROOFBIRD_THREADS")
        .map_or(6, |value| value.parse::<usize>().unwrap().max(2));
    let start = Instant::now();
    let pipeline = CorrectionPipeline::new(load(threads), SpellingCorrector::new());
    let load_time = start.elapsed();

    let mut score = Score::default();
    let mut paragraphs = Vec::new();
    let mut cold = None;
    for sample in CORPUS.into_iter().flat_map(samples) {
        let id = sample["id"].as_str().unwrap();
        let input = sample["input"].as_str().unwrap();
        let reference = sample["reference"].as_str().unwrap();
        let (output, timing) = check(&pipeline, input);
        cold.get_or_insert(timing);
        score.record(input, reference, &output);
        if id.starts_with("email-") || id.starts_with("long-") {
            paragraphs.push(input.to_owned());
        }
        if input == reference {
            assert_eq!(output, input, "clean sample changed: {id}");
        }
        for literal in sample["protect"].as_array().into_iter().flatten() {
            let literal = literal.as_str().unwrap();
            assert_eq!(
                output.matches(literal).count(),
                input.matches(literal).count(),
                "protected text changed in {id}"
            );
        }
    }
    let seeded = score.fixed + score.missed;
    assert_eq!(seeded, 38);
    println!(
        "Composed (Proofbird + Harper spelling): {}/{seeded} fixed, {} missed, {} wrong; clean and protected samples passed",
        score.fixed, score.missed, score.wrong
    );
    assert!(
        score.fixed >= FIXED_FLOOR,
        "composed stack fixed {} of {seeded}, below the floor of {FIXED_FLOOR}",
        score.fixed
    );

    let mut probe_fixed = 0;
    let mut probe_wrong = 0;
    for sample in samples(include_str!("fixtures/corrections/probe.json")) {
        let input = sample["input"].as_str().unwrap();
        let reference = sample["reference"].as_str().unwrap();
        let (output, _) = check(&pipeline, input);
        probe_fixed += usize::from(output == reference);
        probe_wrong += usize::from(output != input && output != reference);
    }
    let traps: Vec<String> =
        serde_json::from_str(include_str!("fixtures/corrections/traps.json")).unwrap();
    let changed = traps
        .iter()
        .filter(|input| check(&pipeline, input).0 != **input)
        .count();
    println!(
        "Probe: {probe_fixed}/42 fixed, {probe_wrong} wrong; {changed}/30 clean traps changed"
    );
    assert!(
        changed <= TRAPS_CEILING,
        "{changed} of 30 clean traps changed; the ceiling is {TRAPS_CEILING}"
    );

    let cold = cold.unwrap();
    println!(
        "CPU threads: {threads}; load: {:.1} ms; first cold check: {:.1} ms",
        milliseconds(load_time),
        milliseconds(cold.total)
    );
    let before = machine_conditions();
    let cpu_before = cpu_ticks();
    let mut first = Vec::new();
    let mut total = Vec::new();
    for _ in 0..5 {
        for input in &paragraphs {
            let (_, timing) = check(&pipeline, input);
            first.extend(timing.first);
            total.push(timing.total);
        }
    }
    let cpu_after = cpu_ticks();
    println!("Before: {before}");
    println!("After: {}", machine_conditions());
    if let (Some((all0, busy0, own0)), Some((all1, busy1, own1))) = (cpu_before, cpu_after) {
        let all = all1.saturating_sub(all0);
        let other = busy1
            .saturating_sub(busy0)
            .saturating_sub(own1.saturating_sub(own0));
        if all > 0 {
            println!(
                "Host CPU busy excluding this process: {:.1}%",
                100.0 * other as f64 / all as f64
            );
        }
    }
    distribution("First correction", &mut first);
    distribution("Full paragraph", &mut total);
    let p95 = total[(total.len() * 95).div_ceil(100) - 1];
    assert!(
        p95 < Duration::from_secs(1),
        "full-paragraph p95 {:.1} ms is over the 1 s budget",
        milliseconds(p95)
    );
    println!(
        "{} of {} paragraphs completed within 1 s",
        total
            .iter()
            .filter(|elapsed| **elapsed < Duration::from_secs(1))
            .count(),
        total.len()
    );

    let input = "We was waiting. Fix teh quick fox. Email dev+notes@example.com.";
    assert_eq!(
        check(&pipeline, input).0,
        "We were waiting. Fix the quick fox. Email dev+notes@example.com."
    );
    assert_eq!(
        check(&pipeline, "Teh people jumps eveytime their working").0,
        "The people jump every time they're working"
    );
    pipeline.dictionary().replace(["teh".to_owned()]);
    assert_eq!(
        check(&pipeline, input).0,
        "We were waiting. Fix teh quick fox. Email dev+notes@example.com."
    );
    assert!(
        check(&pipeline, "Teh quick fox.").0.starts_with("Teh "),
        "dictionary must still protect sentence-initial Teh"
    );
}

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn fast_splits_evetime_alongside_other_fixes_and_undo_restores_the_original() {
    let pipeline = CorrectionPipeline::new(load(2), SpellingCorrector::new())
        .with_lexical_capitals(gram_spelling::has_lexical_capital);
    for (input, expected) in [
        ("We wave evetime we meet.", "We wave every time we meet."),
        (
            "Evetime it rains, we stay inside.",
            "Every time it rains, we stay inside.",
        ),
        (
            "Evetime I see them, I wave.",
            "Every time I see them, I wave.",
        ),
        (
            "We wave evetime teh bus passes.",
            "We wave every time the bus passes.",
        ),
        (
            "At the café, we wave evetime we meet.",
            "At the café, we wave every time we meet.",
        ),
        (
            "Teh birds sings evetime their flying.",
            "The birds sing every time they're flying.",
        ),
        (
            "Use ${evetime} in teh script.",
            "Use ${evetime} in the script.",
        ),
        (
            r#"Log "${evetime:-${fallback}}" in teh script."#,
            r#"Log "${evetime:-${fallback}}" in the script."#,
        ),
        (
            "Use meeitngnotes->render() in teh example.",
            "Use meeitngnotes->render() in the example.",
        ),
        (
            "We log `evetime` evetime we meet.",
            "We log `evetime` every time we meet.",
        ),
    ] {
        let edits = block_on(pipeline.correct(input).try_collect::<Vec<_>>()).unwrap();
        let fix = apply_corrections_to_text(input, edits).unwrap().unwrap();
        assert_eq!(fix.text, expected, "{input}");
        assert_eq!(check(&pipeline, &fix.text).0, expected);
        assert_eq!(fix.undo.apply(&fix.text).unwrap(), input);
    }
    for text in [
        "Evetime plans to expand.",
        "Evetime it is.",
        "I called Dr. Evetime this morning, and she answered.",
        "Evetime this Friday, then Timebox next week.",
        "Evetime this fall, then Timebox next spring.",
        "Meeitngnotes we use for agendas, and Timebox we use for scheduling.",
        "Use ${evetime} in the script.",
        "I installed Evetime a few days ago.",
        "Message @jane.teh and @jane.evetime for details.",
        "See ::evetime for details.",
        "Call evetime::<usize>() when ready.",
        "Call parser::evetime when ready.",
        "See evetime::parse and 2evetime.",
    ] {
        assert_eq!(check(&pipeline, text).0, text);
    }
    pipeline.dictionary().replace(["evetime".to_owned()]);
    assert_eq!(
        check(&pipeline, "We wave evetime teh bus passes.").0,
        "We wave evetime the bus passes."
    );
}

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn fast_preserves_final_too_beside_numbered_citations() {
    let pipeline = CorrectionPipeline::new(load(2), SpellingCorrector::new())
        .with_lexical_capitals(gram_spelling::has_lexical_capital);
    for (input, expected) in [
        ("We agree too[1].", "We agree too[1]."),
        ("We agree too.[1]", "We agree too.[1]"),
        ("They came too[1].", "They came too[1]."),
        ("I need too go.[1]", "I need to go.[1]"),
        ("They came, too!", "They came, too!"),
        (
            "They came too.[1] Bring teh map.",
            "They came too.[1] Bring the map.",
        ),
    ] {
        assert_eq!(check(&pipeline, input).0, expected, "{input}");
    }
}

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn fast_preserves_literal_paths_in_the_applied_result() {
    let pipeline = CorrectionPipeline::new(load(2), SpellingCorrector::new())
        .with_lexical_capitals(gram_spelling::has_lexical_capital);
    for (input, expected) in [
        ("I sent teh file.", "I sent the file."),
        ("PATH=/opt/teh/bin", "PATH=/opt/teh/bin"),
        (
            "I sent teh file (PATH=/opt/teh/bin).",
            "I sent the file (PATH=/opt/teh/bin).",
        ),
    ] {
        let edits = block_on(pipeline.correct(input).try_collect::<Vec<_>>()).unwrap();
        let fix = apply_corrections_to_text(input, edits).unwrap();
        assert_eq!(fix.as_ref().map_or(input, |fix| &fix.text), expected);
        if let Some(fix) = fix {
            assert_eq!(fix.undo.apply(&fix.text).unwrap(), input);
        }
    }
}

#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn fast_keeps_grammar_context_across_internal_abbreviations() {
    let pipeline = CorrectionPipeline::new(load(2), SpellingCorrector::new())
        .with_lexical_capitals(gram_spelling::has_lexical_capital);
    for (input, expected) in [
        (
            "Are Dr. Wren available this afternoon?",
            "Is Dr. Wren available this afternoon?",
        ),
        (
            "Does Dr. Wren know where the lab is?",
            "Does Dr. Wren know where the lab is?",
        ),
        (
            "Did J. Wren leave a message?",
            "Did J. Wren leave a message?",
        ),
        (
            "We have a meeting at 9 a.m. The door will be open.",
            "We have a meeting at 9 a.m. The door will be open.",
        ),
        (
            "The invoice came from Juniper Inc. It arrived on Monday.",
            "The invoice came from Juniper Inc. It arrived on Monday.",
        ),
    ] {
        let edits = block_on(pipeline.correct(input).try_collect::<Vec<_>>()).unwrap();
        let steps = review_steps(input, edits.clone()).unwrap();
        assert_eq!(steps.len(), usize::from(input != expected), "{input}");
        for corrections in [edits, steps] {
            match apply_corrections_to_text(input, corrections).unwrap() {
                Some(fix) => {
                    assert_eq!(fix.text, expected, "{input}");
                    assert_eq!(fix.undo.apply(&fix.text).unwrap(), input);
                }
                None => assert_eq!(input, expected),
            }
        }
    }
}

/// Each line gives the source, phrase group, error size, input and expected output.
/// Keep the evaluation pairs separate from the pairs used to develop the rule.
#[test]
#[ignore = "requires pinned Proofbird assets; see docs/correction-benchmark.md"]
fn joined_word_benchmark() {
    let pipeline = CorrectionPipeline::new(load(2), SpellingCorrector::new())
        .with_lexical_capitals(gram_spelling::has_lexical_capital);
    for (name, fixture) in [
        ("dev", include_str!("fixtures/joined-dev.tsv")),
        ("evaluation", include_str!("fixtures/joined-evaluation.tsv")),
    ] {
        let mut unstable = 0;
        let mut totals = std::collections::BTreeMap::new();
        for row in fixture.lines() {
            let fields: Vec<_> = row.split('\t').collect();
            let [source, group, size, input, reference] = fields[..] else {
                panic!("Invalid joined word fixture {row}");
            };
            let edits = block_on(pipeline.correct(input).try_collect::<Vec<_>>()).unwrap();
            let fix = apply_corrections_to_text(input, edits).unwrap();
            let actual = fix.as_ref().map_or(input, |fix| fix.text.as_str());
            if let Some(fix) = &fix {
                assert_eq!(fix.undo.apply(actual).unwrap(), input);
                if check(&pipeline, actual).0 != actual {
                    unstable += 1;
                    println!("Repeat changed {actual:?}");
                }
            }
            if source == "control" {
                assert_eq!(actual, input);
            }
            let counts = totals.entry((source, group, size)).or_insert([0; 3]);
            if actual == reference {
                counts[0] += 1;
            } else if actual == input {
                counts[1] += 1;
            } else {
                counts[2] += 1;
            }
        }
        println!("{name}: {unstable} changes on repeat");
        for ((source, group, size), [exact, missed, wrong]) in totals {
            println!(
                "{name} {source} {group} {size}: {exact} exact, {missed} missed, {wrong} wrong"
            );
        }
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

fn samples(fixture: &str) -> Vec<Value> {
    serde_json::from_str(fixture).unwrap()
}

struct Timing {
    first: Option<Duration>,
    total: Duration,
}

fn check(corrector: &impl Corrector, input: &str) -> (String, Timing) {
    let start = Instant::now();
    let (mut edits, first) = block_on(async {
        let mut pending = corrector.correct(input);
        let first = pending.try_next().await.unwrap();
        let timing = first.as_ref().map(|_| start.elapsed());
        let remaining: Vec<Correction> = pending.try_collect().await.unwrap();
        (
            first.into_iter().chain(remaining).collect::<Vec<_>>(),
            timing,
        )
    });
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut output = input.to_owned();
    for edit in edits.into_iter().rev() {
        output.replace_range(edit.range, &edit.replacement);
    }
    (
        output,
        Timing {
            first,
            total: start.elapsed(),
        },
    )
}

fn distribution(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    let n = samples.len();
    if n > 0 {
        println!(
            "{label} ({n}): p50 {:.1} ms, p95 {:.1} ms",
            milliseconds((samples[(n - 1) / 2] + samples[n / 2]) / 2),
            milliseconds(samples[(n * 95).div_ceil(100) - 1])
        );
    }
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn machine_conditions() -> String {
    let power = Command::new("powerprofilesctl")
        .arg("get")
        .output()
        .ok()
        .filter(|result| result.status.success())
        .and_then(|result| String::from_utf8(result.stdout).ok());
    let mut ac = Vec::new();
    if let Ok(devices) = fs::read_dir("/sys/class/power_supply") {
        for device in devices.flatten() {
            if let Ok(online) = fs::read_to_string(device.path().join("online")) {
                ac.push(format!(
                    "{}={}",
                    device.file_name().to_string_lossy(),
                    online.trim()
                ));
            }
        }
    }
    let load = fs::read_to_string("/proc/loadavg").ok();
    let rss = fs::read_to_string("/proc/self/status").ok();
    format!(
        "power={}, AC={}, load(1m)={}, {}",
        power.as_deref().map_or("unknown", str::trim),
        if ac.is_empty() {
            "unknown".to_owned()
        } else {
            ac.join(",")
        },
        load.as_deref()
            .and_then(|value| value.split_whitespace().next())
            .unwrap_or("unknown"),
        rss.as_deref()
            .and_then(|value| value.lines().find(|line| line.starts_with("VmHWM:")))
            .unwrap_or("peak RSS unknown")
    )
}

fn cpu_ticks() -> Option<(u64, u64, u64)> {
    let host = fs::read_to_string("/proc/stat").ok()?;
    let fields = host.lines().next()?.split_whitespace().skip(1).take(8);
    let ticks = fields
        .map(str::parse::<u64>)
        .collect::<Result<Vec<u64>, _>>()
        .ok()?;
    let total: u64 = ticks.iter().sum();
    let busy = total.checked_sub(ticks.get(3)? + ticks.get(4)?)?;
    let process = fs::read_to_string("/proc/self/stat").ok()?;
    let fields = process.rsplit_once(')')?.1.split_whitespace();
    let own = fields
        .skip(11)
        .take(2)
        .map(str::parse::<u64>)
        .sum::<Result<u64, _>>()
        .ok()?;
    Some((total, busy, own))
}
