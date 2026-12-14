//! Benchmark for the context spike (#106). See docs/context-correction-spike.md.
//!
//! It prints totals only. No text from an external corpus reaches the log.

#[path = "support/corpus_score.rs"]
mod corpus_score;
#[allow(dead_code)]
#[path = "support/correction_score.rs"]
mod correction_score;

use std::{collections::BTreeMap, env, fs, path::PathBuf, time::Instant};

use futures::{executor::block_on, future::BoxFuture};
use gram_core::{
    Correction, CorrectionError, CorrectionPipeline, Dictionary,
    engines::{
        context::{
            CandidateKind, CandidateSource, ContextCorrector, ContextModel, Margins, Scored, Sides,
            Site, Sites,
        },
        context_typing::ContextTyping,
        proofbird::Proofbird,
        word_pairs::WordPairs,
    },
};
use gram_spelling::{SpellingCorrector, context::EnglishCandidates};
use serde_json::Value;

use corpus_score::{CorpusCounts, CorpusItem, CorpusReport, missed_edits, parse_corpus};

const CORPUS: [&str; 5] = [
    include_str!("fixtures/corrections/chat.json"),
    include_str!("fixtures/corrections/clean.json"),
    include_str!("fixtures/corrections/email.json"),
    include_str!("fixtures/corrections/long.json"),
    include_str!("fixtures/corrections/protected.json"),
];
const PROBES: &str = include_str!("fixtures/corrections/probe.json");
const TRAPS: &str = include_str!("fixtures/corrections/traps.json");
const EVERYDAY: &str = include_str!("fixtures/corrections/everyday.json");

const OFF: f32 = f32::INFINITY;

/// The margins that `context_sweep` found best. They are fixed before the sealed run.
fn margins(engine: &str, sides: Sides) -> Margins {
    let [spelling, form, confusion, slip, recheck] = match (engine, sides) {
        ("pairs", Sides::Neither) => [OFF, OFF, OFF, OFF, 2.0],
        ("pairs", Sides::Left) => [OFF, OFF, OFF, 12.0, 0.0],
        ("pairs", Sides::Both) => [8.0, OFF, 9.0, 12.0, 3.0],
        ("typing", Sides::Neither) => [4.0, OFF, OFF, OFF, 1.0],
        ("typing", Sides::Left) => [8.0, 7.0, OFF, OFF, 1.0],
        ("typing", Sides::Both) => [10.0, OFF, 9.0, 8.0, 1.0],
        _ => [OFF; 5],
    };
    Margins {
        spelling,
        form,
        confusion,
        slip,
        recheck,
        runner_up: 1.0,
    }
}

enum Model {
    /// Fast alone.
    None,
    Pairs(WordPairs),
    Typing(Box<ContextTyping>),
}

impl ContextModel for Model {
    fn gains<'a>(
        &'a self,
        text: &'a str,
        sites: &'a [Site],
        sides: Sides,
        margins: &'a Margins,
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, CorrectionError>> {
        match self {
            Self::None => Box::pin(async { Ok(Vec::new()) }),
            Self::Pairs(model) => model.gains(text, sites, sides, margins),
            Self::Typing(model) => model.gains(text, sites, sides, margins),
        }
    }
}

/// Fast alone has no candidates.
struct Source(Option<EnglishCandidates>);

impl CandidateSource for Source {
    fn sites(&self, text: &str) -> Sites {
        self.0
            .as_ref()
            .map_or_else(Sites::default, |source| source.sites(text))
    }
}

type Engine = ContextCorrector<CorrectionPipeline, Source, Model>;

fn path(name: &str) -> PathBuf {
    PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name}")))
}

fn sides() -> Sides {
    match env::var("GRAM_BENCH_SIDES").as_deref() {
        Ok("neither") => Sides::Neither,
        Ok("left") => Sides::Left,
        Ok("both") | Err(_) => Sides::Both,
        Ok(other) => panic!("GRAM_BENCH_SIDES is left, both or neither, not {other:?}"),
    }
}

fn load() -> (String, Engine) {
    let engine = env::var("GRAM_BENCH_ENGINE").unwrap_or_else(|_| "fast".to_owned());
    let sides = sides();
    let start = Instant::now();
    let runtime = path("GRAM_ONNX_RUNTIME");
    let fast = CorrectionPipeline::new(
        Proofbird::load(&path("GRAM_PROOFBIRD_DIR"), &runtime, 6).unwrap(),
        SpellingCorrector::new(),
    );
    let model = match engine.as_str() {
        "fast" => Model::None,
        "pairs" => Model::Pairs(WordPairs::load(&path("GRAM_CONTEXT_PAIRS")).unwrap()),
        "typing" => {
            let mut model = ContextTyping::load(&path("GRAM_CONTEXT_TYPING"), &runtime, 6).unwrap();
            if let Ok(limit) = env::var("GRAM_BENCH_BRANCH_TOKENS") {
                model.branch_tokens = limit.parse().unwrap();
            }
            Model::Typing(Box::new(model))
        }
        other => panic!("GRAM_BENCH_ENGINE is fast, pairs or typing, not {other:?}"),
    };
    let source = Source((engine != "fast").then(EnglishCandidates::new));
    let corrector = ContextCorrector {
        fast,
        source,
        model,
        sides,
        margins: margins(&engine, sides),
        dictionary: Dictionary::default(),
    };
    let label = if engine == "fast" {
        engine
    } else {
        format!("{engine} ({sides:?})")
    };
    println!("{label}: cold load {:.1} ms", since(start));
    (label, corrector)
}

fn since(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1_000.0
}

fn apply(text: &str, edits: &[Correction]) -> String {
    let mut output = text.to_owned();
    for edit in edits.iter().rev() {
        output.replace_range(edit.range.clone(), &edit.replacement);
    }
    output
}

fn correct(engine: &Engine, text: &str) -> String {
    apply(text, &block_on(engine.corrections(text)).unwrap())
}

/// Every file in `GRAM_BENCH_CORPUS`, separated by `:`.
fn corpora() -> Vec<(String, Vec<CorpusItem>)> {
    let Some(files) = env::var_os("GRAM_BENCH_CORPUS") else {
        return Vec::new();
    };
    env::split_paths(&files)
        .map(|file| {
            let name = file.file_stem().unwrap().to_string_lossy().into_owned();
            (name, parse_corpus(&fs::read_to_string(&file).unwrap()))
        })
        .collect()
}

fn samples(fixture: &str) -> Vec<Value> {
    serde_json::from_str(fixture).unwrap()
}

fn latency(label: &str, mut times: Vec<f64>) {
    if times.is_empty() {
        return;
    }
    times.sort_by(f64::total_cmp);
    let n = times.len();
    println!(
        "{label} ({n}): p50 {:.1} ms, p95 {:.1} ms",
        (times[(n - 1) / 2] + times[n / 2]) / 2.0,
        times[(n * 95).div_ceil(100) - 1]
    );
}

fn machine() -> String {
    let read = |path| fs::read_to_string(path).unwrap_or_else(|_| "unknown".into());
    format!(
        "profile={}, AC={}, load(1m)={}",
        read("/sys/firmware/acpi/platform_profile").trim(),
        read("/sys/class/power_supply/AC/online").trim(),
        read("/proc/loadavg").split(' ').next().unwrap()
    )
}

fn peak_memory() -> usize {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|line| line.split_whitespace().next()?.parse::<usize>().ok())
        .unwrap_or(0)
        / 1024
}

/// The repo's own fixtures: totals for the seeded corpus, probes, traps and Protected text.
fn fixtures(engine: &Engine) {
    let mut seeds = correction_score::Score::default();
    let (mut clean, mut protected) = (0, 0);
    for sample in CORPUS.into_iter().flat_map(samples) {
        let input = sample["input"].as_str().unwrap();
        let reference = sample["reference"].as_str().unwrap();
        let output = correct(engine, input);
        seeds.record(input, reference, &output);
        clean += usize::from(input == reference && output != input);
        for item in sample["protect"].as_array().into_iter().flatten() {
            let item = item.as_str().unwrap();
            protected += usize::from(input.matches(item).count() != output.matches(item).count());
        }
    }
    let (mut fixed, mut wrong, mut traps) = (0, 0, 0);
    for sample in samples(PROBES) {
        let input = sample["input"].as_str().unwrap();
        let output = correct(engine, input);
        let right = output == sample["reference"].as_str().unwrap();
        fixed += usize::from(right);
        wrong += usize::from(!right && output != input);
    }
    for text in serde_json::from_str::<Vec<String>>(TRAPS).unwrap() {
        traps += usize::from(correct(engine, &text) != text);
    }
    println!(
        "fixtures: seeded {}/{} fixed, {} wrong; probes {fixed}/42 fixed, {wrong} wrong; traps {traps}/30 changed; clean {clean}/3 changed; Protected text {protected}/16 changed",
        seeds.fixed,
        seeds.fixed + seeds.missed,
        seeds.wrong
    );
}

#[test]
#[ignore = "requires pinned assets; see docs/context-correction-spike.md"]
fn context_benchmark() {
    let (label, engine) = load();
    let before = machine();
    let start = Instant::now();
    correct(&engine, "The first check also warms up the models.");
    println!("first check {:.1} ms", since(start));
    for (name, items) in corpora() {
        let mut report = CorpusReport::default();
        let (mut times, mut negations) = (Vec::new(), 0);
        for row in &items {
            let start = Instant::now();
            let scored = block_on(engine.score(&row.item.input, &engine.margins)).unwrap();
            let output = apply(&row.item.input, &engine.decide(&scored, &engine.margins));
            times.push(since(start));
            negations += scored.negations;
            report.record(row, &output, false);
        }
        report.print_summary(&format!("{label}, {name}, {} items", items.len()));
        println!("  candidates dropped for a negation: {negations}");
        latency("  warm items", times);
    }
    fixtures(&engine);
    let mut everyday = CorpusReport::default();
    for row in parse_corpus(EVERYDAY) {
        everyday.record(&row, &correct(&engine, &row.item.input), false);
    }
    print_counts("everyday.json", everyday.group("all"));

    let paragraphs: Vec<Value> = CORPUS
        .into_iter()
        .flat_map(samples)
        .filter(|sample| {
            let id = sample["id"].as_str().unwrap();
            id.starts_with("email-") || id.starts_with("long-")
        })
        .collect();
    let mut times = Vec::new();
    for _ in 0..5 {
        for sample in &paragraphs {
            let start = Instant::now();
            correct(&engine, sample["input"].as_str().unwrap());
            times.push(since(start));
        }
    }
    latency("full paragraph", times);
    println!(
        "before {before}; after {}; peak memory {} MiB",
        machine(),
        peak_memory()
    );
}

fn print_counts(label: &str, c: CorpusCounts) {
    println!(
        "{label}: exact {}, partial {}, missed {}, wrong {}; words {}/{}/{}; marks {}/{}/{}; controls {} ({} edits); case {}",
        c.exact,
        c.partial,
        c.missed,
        c.wrong,
        c.words.matched,
        c.words.missed,
        c.words.extra,
        c.punctuation.matched,
        c.punctuation.missed,
        c.punctuation.extra,
        c.controls_changed,
        c.control_edits,
        c.case.matched + c.case.extra + c.control_case_edits
    );
}

/// Each kind of candidate on its own, at a range of margins. Scores are worked out once.
#[test]
#[ignore = "requires pinned assets; see docs/context-correction-spike.md"]
fn context_sweep() {
    let (label, mut engine) = load();
    // Low margins keep many more candidates, so the time limit would skew the scores.
    if let Model::Typing(model) = &mut engine.model {
        model.branch_tokens = 1_024;
    }
    // Looser margins than these make hundreds of wrong edits and slow the sweep down.
    let loose = Margins {
        spelling: 4.0,
        form: 4.0,
        confusion: 4.0,
        slip: 4.0,
        recheck: 0.0,
        runner_up: 1.0,
    };
    let scored: Vec<(String, Vec<(CorpusItem, Scored)>)> = corpora()
        .into_iter()
        .chain([("everyday".to_owned(), parse_corpus(EVERYDAY))])
        .map(|(name, items)| {
            let rows = items
                .into_iter()
                .map(|row| {
                    let scored = block_on(engine.score(&row.item.input, &loose)).unwrap();
                    (row, scored)
                })
                .collect();
            (name, rows)
        })
        .collect();
    let mut sizes = BTreeMap::new();
    for (name, rows) in &scored {
        let size = rows.iter().fold((0, 0), |sum, (_, scored)| {
            let (sites, candidates) = scored.size();
            (sum.0 + sites, sum.1 + candidates)
        });
        sizes.insert(name, size);
    }
    println!("{label}: words with candidates, and candidates: {sizes:?}");
    let off = Margins {
        spelling: OFF,
        form: OFF,
        confusion: OFF,
        slip: OFF,
        recheck: OFF,
        runner_up: 1.0,
    };
    // The value of a set of margins: a wrong item or a changed control costs three fixes.
    // The non-commercial file is measured here but never counts, so it tunes nothing.
    // Returns the value and how many clean web sentences changed.
    let run = |label: &str, margins: Margins| {
        let (mut value, mut web) = (0, 0);
        for (name, rows) in &scored {
            let mut report = CorpusReport::default();
            for (row, scored) in rows {
                let edits = engine.decide(scored, &margins);
                report.record(row, &apply(&row.item.input, &edits), false);
            }
            let counts = report.group("all");
            print_counts(&format!("{label} {name}"), counts);
            match name.as_str() {
                "open" | "everyday" => {
                    value +=
                        counts.exact as i32 - 3 * (counts.wrong + counts.controls_changed) as i32;
                }
                "web" => web = counts.controls_changed,
                _ => {}
            }
        }
        (value, web)
    };
    let set = |margins: &mut Margins, kind, margin| match kind {
        CandidateKind::Spelling => margins.spelling = margin,
        CandidateKind::Form => margins.form = margin,
        CandidateKind::Confusion => margins.confusion = margin,
        CandidateKind::Slip => margins.slip = margin,
        CandidateKind::Recheck => margins.recheck = margin,
    };
    let (fast, fast_web) = run("fast", off);
    // One kind may change at most 0.5% more clean web sentences than Fast does.
    let web_limit = fast_web
        + scored
            .iter()
            .find(|(name, _)| name == "web")
            .map_or(0, |(_, rows)| rows.len() / 200);
    let mut best = off;
    for kind in CandidateKind::ALL {
        let mut most = fast;
        // From strict to loose, so a tie keeps the stricter margin.
        let loosest = if kind == CandidateKind::Recheck { 0 } else { 4 };
        for step in (loosest..=12).rev() {
            let mut margins = off;
            set(&mut margins, kind, step as f32);
            let (value, web) = run(&format!("{kind:?} {step}"), margins);
            if value > most && web <= web_limit {
                most = value;
                set(&mut best, kind, step as f32);
            }
        }
        println!("{kind:?}: best value {most}, Fast {fast}");
    }
    println!("best margins: {best:?}");
    run("best", best);
    run("chosen", engine.margins);
    for kind in CandidateKind::ALL {
        let mut margins = engine.margins;
        set(&mut margins, kind, OFF);
        run(&format!("without {kind:?}"), margins);
    }
}

/// What the candidate list can reach at all, whatever the model says. Counts the word edits
/// that Fast leaves undone.
#[test]
#[ignore = "requires pinned assets; see docs/context-correction-spike.md"]
fn context_reach() {
    let (_, engine) = load();
    let source = EnglishCandidates::new();
    for (name, items) in corpora() {
        let mut reach: BTreeMap<(String, &str), usize> = BTreeMap::new();
        for row in &items {
            let after = correct(&engine, &row.item.input);
            let sites = source.sites(&after).sites;
            for (old, new) in missed_edits(&row.item, &after) {
                let listed = |old: &str, new: &str| {
                    sites.iter().any(|site| {
                        let word = after[site.range.clone()].to_lowercase().replace('’', "'");
                        word == old
                            && site.candidates.iter().any(|candidate| {
                                candidate.text.to_lowercase().replace('’', "'") == new
                            })
                    })
                };
                let group = match (old.as_slice(), new.as_slice()) {
                    ([old], [new]) if listed(old, new) => "a candidate",
                    ([_], [_]) => "one word, not a candidate",
                    ([], _) => "a missing word",
                    (_, []) => "an extra word",
                    _ => "a split, joined or rewritten phrase",
                };
                for key in ["all".to_owned(), row.item.category.clone()] {
                    *reach.entry((key, group)).or_default() += 1;
                }
            }
        }
        println!("{name}: word edits that Fast leaves undone");
        for ((category, group), count) in reach {
            println!("  {category}: {group}: {count}");
        }
    }
}
