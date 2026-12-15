use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

use futures::{StreamExt, TryStreamExt};
use gram::provider::local::{Asset, LocalAssets, LocalProvider, ProcessLauncher};
use gram_core::{
    CORRECTION_INSTRUCTIONS, Correction, CorrectionEngine, CorrectionError, CorrectionPipeline,
    Corrector, HoldReason, diff_llm_corrections, engines::proofbird::Proofbird, hold_back_unwanted,
    logline::Flow,
};
use gram_spelling::SpellingCorrector;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::*;

use super::{
    corpus_score::{CorpusReport, parse_corpus},
    correction_score::{self, EverydayItem, EverydayReport, parse_everyday},
};

const CORPUS: [&str; 5] = [
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/chat.json"),
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/clean.json"),
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/email.json"),
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/long.json"),
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/protected.json"),
];
const PROBES: &str =
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/probe.json");
const TRAPS: &str =
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/traps.json");
const EVERYDAY: &str =
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/everyday.json");

const PASSAGES: &str =
    include_str!("../../../../../gram-spelling/tests/fixtures/corrections/passages.json");

struct BenchHarness {
    engine: String,
    model_label: String,
    local_engine: bool,
    corrector: RoutedCorrector,
    rewriter: ConfiguredRewriter,
    config: SharedConfig,
}

impl BenchHarness {
    /// Empty the sentence cache, as any settings change does.
    fn forget(&self) {
        self.config.set(self.config.get());
    }

    /// Check one text, and say whether any answer was unusable. `GRAM_BENCH_WHOLE=1` sends the
    /// whole passage in one request, as before #111.
    async fn check(&self, input: &str) -> (String, bool) {
        let run = if env::var_os("GRAM_BENCH_WHOLE").is_some() {
            assert!(self.local_engine, "GRAM_BENCH_WHOLE needs local_llm");
            check_whole(&self.rewriter, input).await
        } else {
            check_parts(&self.corrector, input).await
        };
        (run.output, run.failed > 0)
    }

    /// Ask about another text, so the server has nothing left of the last one to reuse.
    async fn other_text(&self) {
        check_whole(&self.rewriter, "Somethng else entirely goes hear now.").await;
    }
}

async fn setup_harness() -> BenchHarness {
    let engine = env::var("GRAM_BENCH_ENGINE").unwrap_or_else(|_| "fast".to_owned());
    let snapshot = config::parse_snapshot(&format!("[corrections]\nengine = {engine:?}")).unwrap();
    let local_engine = snapshot.core.correction_engine == CorrectionEngine::LocalLlm;
    assert!(
        snapshot.core.correction_engine == CorrectionEngine::Fast || local_engine,
        "correction_benchmark supports fast or local_llm, got {engine:?}"
    );

    let (local, model_label) = if local_engine {
        let data = PathBuf::from(
            env::var_os("GRAM_BENCH_LOCAL_DATA")
                .expect("set GRAM_BENCH_LOCAL_DATA to an isolated folder holding rewrite/"),
        );
        let runtime = PathBuf::from(
            env::var_os("XDG_RUNTIME_DIR")
                .expect("set XDG_RUNTIME_DIR to an isolated runtime directory"),
        );
        let (local, label) = build_local_provider(&data, runtime);
        assert!(
            local.assets().installed(),
            "stage the pinned local runtime and model assets under GRAM_BENCH_LOCAL_DATA"
        );
        (Some(local), label)
    } else {
        (None, "Proofbird+Harper".to_owned())
    };

    let config = SharedConfig::new(snapshot);
    let load_start = Instant::now();
    if let Some(local) = &local {
        local.warm_up(None).await.unwrap();
    }
    let fast = if local_engine {
        SharedCorrector::unavailable()
    } else {
        let assets =
            PathBuf::from(env::var_os("GRAM_PROOFBIRD_DIR").expect("set GRAM_PROOFBIRD_DIR"));
        let runtime =
            PathBuf::from(env::var_os("GRAM_ONNX_RUNTIME").expect("set GRAM_ONNX_RUNTIME"));
        let threads = env::var("GRAM_PROOFBIRD_THREADS")
            .map_or(6, |value| value.parse::<usize>().unwrap().max(2));
        let proofbird = Proofbird::load(&assets, &runtime, threads).unwrap();
        SharedCorrector::new(CorrectionPipeline::new(proofbird, SpellingCorrector::new()))
    };
    let rewriter = ConfiguredRewriter::from_snapshot(config.clone(), local);
    let corrector = RoutedCorrector::new(fast, config.clone(), rewriter.clone());
    println!(
        "{engine} ({model_label}): cold load {:.2} ms",
        load_start.elapsed().as_secs_f64() * 1_000.0
    );

    BenchHarness {
        engine,
        model_label,
        local_engine,
        corrector,
        rewriter,
        config,
    }
}

fn build_local_provider(
    data: &Path,
    socket_parent: PathBuf,
) -> (LocalProvider<SystemClock>, String) {
    let pinned = LocalAssets::pinned(data);
    let Some(override_path) = env::var_os("GRAM_BENCH_MODEL").map(PathBuf::from) else {
        return (
            LocalProvider::installed_under(data.to_path_buf(), Some(socket_parent), SystemClock),
            "Qwen3.5-0.8B (pinned)".to_owned(),
        );
    };

    let (size, sha256) = file_size_and_sha256(&override_path).expect("read GRAM_BENCH_MODEL");
    if let Ok(expected_sha) = env::var("GRAM_BENCH_MODEL_SHA") {
        assert_eq!(
            sha256, expected_sha,
            "GRAM_BENCH_MODEL SHA-256 mismatch (file left untouched)"
        );
    }
    let runtime_dir = pinned
        .server_binary()
        .parent()
        .expect("runtime dir")
        .to_path_buf();
    let label = format!(
        "{} sha256={}",
        override_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("custom-model"),
        &sha256[..12]
    );
    println!("GRAM_BENCH_MODEL {label} full_sha256={sha256} size={size}");
    let assets = LocalAssets::new(
        override_path.clone(),
        runtime_dir,
        Asset {
            url: "https://example.invalid/bench-local-model.gguf".into(),
            size,
            sha256,
        },
        Asset {
            url: "https://example.invalid/bench-local-runtime.tar.gz".into(),
            size: 0,
            sha256: String::new(),
        },
    );
    let launcher = ProcessLauncher::new(
        assets.server_binary(),
        override_path,
        Some(socket_parent),
        6,
    );
    (LocalProvider::new(assets, launcher, SystemClock), label)
}

fn file_size_and_sha256(path: &Path) -> io::Result<(u64, String)> {
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    Ok((size, format!("{:x}", digest.finalize())))
}

fn filter_everyday(items: Vec<EverydayItem>) -> Vec<EverydayItem> {
    let Ok(needle) = env::var("GRAM_BENCH_FILTER") else {
        return items;
    };
    let filtered: Vec<_> = items
        .into_iter()
        .filter(|item| item.id.contains(&needle) || item.category.contains(&needle))
        .collect();
    assert!(
        !filtered.is_empty(),
        "GRAM_BENCH_FILTER={needle:?} matched no everyday items"
    );
    filtered
}

fn print_latency(label: &str, mut samples: Vec<f64>) {
    if samples.is_empty() {
        return;
    }
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let p50 = (samples[(n - 1) / 2] + samples[n / 2]) / 2.0;
    let p95 = samples[(n * 95).div_ceil(100) - 1];
    let mean = samples.iter().sum::<f64>() / n as f64;
    println!("{label} ({n}): p50 {p50:.2} ms, p95 {p95:.2} ms, mean {mean:.2} ms");
}

async fn run_everyday(harness: &BenchHarness) {
    let items = filter_everyday(parse_everyday(EVERYDAY));
    let before = machine_conditions();
    let mut report = EverydayReport::default();
    let mut warm_ms = Vec::new();
    let mut first_ms = None;

    for (index, item) in items.iter().enumerate() {
        let start = Instant::now();
        let (output, was_rejected) = harness.check(&item.input).await;
        let ms = start.elapsed().as_secs_f64() * 1_000.0;
        if index == 0 {
            first_ms = Some(ms);
        } else {
            warm_ms.push(ms);
        }
        report.record(item, &output, was_rejected);
    }

    if !harness.local_engine {
        assert_eq!(
            report.rejected, 0,
            "an offline tagger returned invalid output"
        );
    }
    report.print_summary(&format!(
        "{} ({}) everyday",
        harness.engine, harness.model_label
    ));
    if let Some(first) = first_ms {
        println!("first item check: {first:.2} ms");
    }
    print_latency("warm everyday items", warm_ms);
    println!("before {before}; after {}", machine_conditions());
    println!(
        "process peak RSS: {} KiB; server peak RSS: {} KiB",
        peak_rss("self").unwrap_or(0),
        server_peak_rss().unwrap_or(0)
    );
}

#[tokio::test]
#[ignore = "requires pinned assets and a private runtime directory; see docs/correction-benchmark.md"]
async fn everyday_correction_benchmark() {
    let harness = setup_harness().await;
    run_everyday(&harness).await;
}

/// What one check of a passage gave, and when.
struct Timed {
    output: String,
    /// Request to the first Correction. `None` if there was none.
    first_ms: Option<f64>,
    /// Request to the end of the last sentence.
    last_ms: f64,
    /// Sentences, or whole passages, that gave no usable answer.
    failed: usize,
}

/// One request for the whole passage, with the shared diff and protection checks.
async fn whole_edits(
    rewriter: &ConfiguredRewriter,
    input: &str,
) -> Result<Vec<Correction>, CorrectionError> {
    let answer = rewriter
        .complete_local(input.to_owned(), CORRECTION_INSTRUCTIONS.into())
        .try_collect::<String>()
        .await
        .expect("the local model answers");
    diff_llm_corrections(input, &answer, &std::collections::HashSet::new())
}

/// Check the whole passage in one request, as before #111, and use the same filter as streaming.
async fn check_whole(rewriter: &ConfiguredRewriter, input: &str) -> Timed {
    let start = Instant::now();
    let edits = whole_edits(rewriter, input).await;
    let failed = usize::from(edits.is_err());
    let edits = hold_back_unwanted(input, edits.unwrap_or_default()).apply;
    let ms = start.elapsed().as_secs_f64() * 1_000.0;
    Timed {
        first_ms: (!edits.is_empty()).then_some(ms),
        last_ms: ms,
        output: apply(input, edits),
        failed,
    }
}

/// The path gram uses. The local LLM answers one sentence at a time.
async fn check_parts(corrector: &impl Corrector, input: &str) -> Timed {
    let start = Instant::now();
    let mut parts = corrector.prepare(input.to_owned(), Flow::Fix).parts;
    let (mut edits, mut first_ms, mut failed) = (Vec::new(), None, 0);
    while let Some(part) = parts.next().await {
        match part {
            Ok(found) => {
                if !found.is_empty() {
                    first_ms.get_or_insert(start.elapsed().as_secs_f64() * 1_000.0);
                }
                edits.extend(found);
            }
            Err(CorrectionError::InvalidOutput) => failed += 1,
            Err(error) => panic!("Correction failed: {error:?}"),
        }
    }
    Timed {
        output: apply(input, edits),
        first_ms,
        last_ms: start.elapsed().as_secs_f64() * 1_000.0,
        failed,
    }
}

fn apply(input: &str, mut edits: Vec<Correction>) -> String {
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut output = input.to_owned();
    for edit in edits.into_iter().rev() {
        output.replace_range(edit.range, &edit.replacement);
    }
    output
}

/// Scores a corpus file kept outside the repo. Prints totals, never its text.
#[tokio::test]
#[ignore = "requires GRAM_BENCH_CORPUS, pinned assets and a private runtime directory; see docs/correction-benchmark.md"]
async fn external_correction_benchmark() {
    let path = PathBuf::from(
        env::var_os("GRAM_BENCH_CORPUS").expect("set GRAM_BENCH_CORPUS to a corpus file"),
    );
    let (_, sha256) = file_size_and_sha256(&path).expect("read GRAM_BENCH_CORPUS");
    let items = parse_corpus(&fs::read_to_string(&path).unwrap());
    let harness = setup_harness().await;
    let before = machine_conditions();
    let mut report = CorpusReport::default();
    let mut unfiltered = CorpusReport::default();
    let mut held_back: BTreeMap<HoldReason, usize> = BTreeMap::new();
    let mut warm_ms = Vec::new();
    for (index, row) in items.iter().enumerate() {
        let start = Instant::now();
        let input = &row.item.input;
        let (output, was_rejected) = if harness.local_engine {
            // Both scores must use the same answers. With sentence context, filtering one
            // sentence can change what the model sees and answers for the next one.
            let edits = whole_edits(&harness.rewriter, input).await;
            let rejected = edits.is_err();
            let edits = edits.unwrap_or_default();
            unfiltered.record(row, &apply(input, edits.clone()), rejected);
            let sorted = hold_back_unwanted(input, edits);
            for (reason, _) in sorted.held_back {
                *held_back.entry(reason).or_default() += 1;
            }
            (apply(input, sorted.apply), rejected)
        } else {
            harness.check(input).await
        };
        let ms = start.elapsed().as_secs_f64() * 1_000.0;
        if index == 0 {
            println!("first item check: {ms:.2} ms");
        } else {
            warm_ms.push(ms);
        }
        report.record(row, &output, was_rejected);
    }
    let label = format!(
        "{} ({}) external corpus, {} items, sha256={sha256}",
        harness.engine,
        harness.model_label,
        items.len()
    );
    if harness.local_engine {
        unfiltered.print_summary(&format!("UNFILTERED {label}"));
        report.print_summary(&format!("FILTERED {label}"));
        println!("  held back: {held_back:?}");
    } else {
        report.print_summary(&label);
    }
    print_latency("warm corpus items", warm_ms);
    println!("before {before}; after {}", machine_conditions());
    println!(
        "process peak RSS: {} KiB; server peak RSS: {} KiB",
        peak_rss("self").unwrap_or(0),
        server_peak_rss().unwrap_or(0)
    );
}

#[tokio::test]
#[ignore = "requires pinned assets and a private runtime directory; see docs/correction-benchmark.md"]
async fn full_correction_benchmark() {
    let harness = setup_harness().await;
    let mut seeds = correction_score::Score::default();
    let (mut clean, mut protected, mut probe_fixed, mut probe_wrong, mut traps) = (0, 0, 0, 0, 0);
    let (mut clean_count, mut protected_count, mut rejected) = (0, 0, 0);
    let before = machine_conditions();
    let mut paragraphs = Vec::new();

    for (index, sample) in CORPUS.into_iter().flat_map(samples).enumerate() {
        let id = sample["id"].as_str().unwrap();
        let input = sample["input"].as_str().unwrap();
        let reference = sample["reference"].as_str().unwrap();
        let start = Instant::now();
        let (output, was_rejected) = harness.check(input).await;
        rejected += usize::from(was_rejected);
        if index == 0 {
            println!(
                "first check {:.2} ms",
                start.elapsed().as_secs_f64() * 1_000.0
            );
        }
        if harness.local_engine {
            seeds.record_sample(&sample, &output);
        } else {
            seeds.record(input, reference, &output);
        }
        if id.starts_with("email-") || id.starts_with("long-") {
            paragraphs.push(input.to_owned());
        }
        if input == reference {
            clean_count += 1;
            clean += usize::from(output != input);
        }
        for item in sample["protect"].as_array().into_iter().flatten() {
            let item = item.as_str().unwrap();
            protected_count += 1;
            protected += usize::from(input.matches(item).count() != output.matches(item).count());
        }
    }

    for sample in samples(PROBES) {
        let input = sample["input"].as_str().unwrap();
        let reference = sample["reference"].as_str().unwrap();
        let (output, was_rejected) = harness.check(input).await;
        rejected += usize::from(was_rejected);
        probe_fixed += usize::from(output == reference);
        probe_wrong += usize::from(output != input && output != reference);
    }
    let trap_texts: Vec<String> = serde_json::from_str(TRAPS).unwrap();
    for input in &trap_texts {
        let (output, was_rejected) = harness.check(input).await;
        rejected += usize::from(was_rejected);
        traps += usize::from(output != *input);
    }
    if !harness.local_engine {
        assert_eq!(rejected, 0, "an offline tagger returned invalid output");
    }
    println!(
        "seeded {}/{} fixed, {} wrong; probes {probe_fixed}/42 fixed, {probe_wrong} wrong; traps {traps}/{} changed; clean {clean}/{clean_count} changed; Protected text {protected}/{protected_count} changed; {rejected} requests rejected",
        seeds.fixed,
        seeds.fixed + seeds.missed,
        seeds.wrong,
        trap_texts.len()
    );

    run_everyday(&harness).await;

    let rounds =
        env::var("GRAM_BENCH_WARM_ROUNDS").map_or(5, |value| value.parse::<usize>().unwrap());
    if rounds > 0 {
        let mut elapsed = Vec::new();
        let mut warm_rejected = 0;
        for _ in 0..rounds {
            for input in &paragraphs {
                let start = Instant::now();
                let (_, was_rejected) = harness.check(input).await;
                warm_rejected += usize::from(was_rejected);
                elapsed.push(start.elapsed().as_secs_f64() * 1_000.0);
            }
        }
        print_latency("full paragraph", elapsed);
        println!("{warm_rejected} warm paragraph requests rejected");
    }
    println!("before {before}; after {}", machine_conditions());
}

fn samples(fixture: &str) -> Vec<Value> {
    serde_json::from_str(fixture).unwrap()
}

/// Time to the first and the last Correction, and fixes that need a neighbouring sentence.
#[tokio::test]
#[ignore = "requires pinned assets and a private runtime directory; see docs/correction-benchmark.md"]
async fn passage_correction_benchmark() {
    let harness = setup_harness().await;
    assert!(harness.local_engine, "set GRAM_BENCH_ENGINE=local_llm");
    let rounds =
        env::var("GRAM_BENCH_WARM_ROUNDS").map_or(3, |value| value.parse::<usize>().unwrap());
    let fixture: Value = serde_json::from_str(PASSAGES).unwrap();
    let latency = fixture["latency"].as_array().unwrap();
    let filter = env::var("GRAM_BENCH_FILTER").unwrap_or_default();
    for sentences in [1, 3, 8] {
        if !filter.is_empty() && filter != sentences.to_string() {
            continue;
        }
        println!("before {sentences}: {}", machine_conditions());
        let inputs: Vec<_> = latency
            .iter()
            .filter(|row| row["sentences"] == sentences)
            .map(|row| row["input"].as_str().unwrap())
            .collect();
        // The model is loaded again for each run here, so the time includes the load.
        let (mut whole, mut parts) = (Vec::new(), Vec::new());
        for input in inputs.iter().take(rounds) {
            harness.rewriter.stop_local();
            whole.push(check_whole(&harness.rewriter, input).await);
            harness.rewriter.stop_local();
            harness.forget();
            parts.push(check_parts(&harness.corrector, input).await);
        }
        report(
            &format!("{sentences} sentences, cold, whole passage"),
            &whole,
        );
        report(&format!("{sentences} sentences, cold, by sentence"), &parts);

        let (mut whole, mut parts) = (Vec::new(), Vec::new());
        let (mut again, mut edited) = (Vec::new(), Vec::new());
        for round in 0..rounds {
            for input in &inputs {
                // In turn, so both see the same load, and each goes first as often.
                for turn in 0..2 {
                    harness.other_text().await;
                    if (round + turn) % 2 == 0 {
                        harness.forget();
                        parts.push(check_parts(&harness.corrector, input).await);
                    } else {
                        whole.push(check_whole(&harness.rewriter, input).await);
                    }
                }
                again.push(check_parts(&harness.corrector, input).await);
                harness.other_text().await;
                // One more word at the end, so only the last sentence is new.
                let longer = format!("{} now.", input.trim_end_matches(['.', '!', '?']));
                edited.push(check_parts(&harness.corrector, &longer).await);
            }
        }
        report(
            &format!("{sentences} sentences, warm, whole passage"),
            &whole,
        );
        report(&format!("{sentences} sentences, warm, by sentence"), &parts);
        report(&format!("{sentences} sentences, nothing changed"), &again);
        report(&format!("{sentences} sentences, last one edited"), &edited);
        println!("after {sentences}: {}", machine_conditions());
    }
    if !filter.is_empty() && filter != "neighbours" {
        return;
    }
    let (mut whole, mut parts) = (Neighbours::default(), Neighbours::default());
    for row in fixture["neighbours"].as_array().unwrap() {
        let input = row["input"].as_str().unwrap();
        harness.forget();
        whole.record(row, "whole", check_whole(&harness.rewriter, input).await);
        parts.record(row, "parts", check_parts(&harness.corrector, input).await);
    }
    println!("neighbours, whole passage: {whole}");
    println!("neighbours, by sentence: {parts}");
}

fn report(label: &str, runs: &[Timed]) {
    let failed: usize = runs.iter().map(|run| run.failed).sum();
    println!("{label}: {} runs, {failed} failed answers", runs.len());
    print_latency(
        "  first Correction",
        runs.iter().filter_map(|run| run.first_ms).collect(),
    );
    print_latency("  end", runs.iter().map(|run| run.last_ms).collect());
}

/// Fixes in invented passages where a sentence needs the one beside it.
#[derive(Default)]
struct Neighbours {
    wanted: usize,
    found: usize,
    clean: usize,
    clean_changed: usize,
    failed: usize,
}

impl Neighbours {
    fn record(&mut self, row: &Value, path: &str, run: Timed) {
        let want = row["want"].as_array().unwrap();
        self.failed += run.failed;
        self.wanted += want.len();
        if want.is_empty() {
            self.clean += 1;
            self.clean_changed += usize::from(run.output != row["input"].as_str().unwrap());
        }
        for choices in want {
            let found = choices
                .as_array()
                .unwrap()
                .iter()
                .any(|choice| run.output.contains(choice.as_str().unwrap()));
            self.found += usize::from(found);
            if !found {
                println!("  {} {path}: no {choices}", row["id"]);
            }
        }
    }
}

impl std::fmt::Display for Neighbours {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}/{} wanted fixes, {}/{} clean passages changed, {} failed answers",
            self.found, self.wanted, self.clean_changed, self.clean, self.failed
        )
    }
}

fn machine_conditions() -> String {
    let read = |path| fs::read_to_string(path).unwrap_or_else(|_| "unknown".into());
    let profile = read("/sys/firmware/acpi/platform_profile");
    let ac = read("/sys/class/power_supply/AC/online");
    let load = read("/proc/loadavg");
    format!(
        "profile={}, AC={}, load(1m)={}",
        profile.trim(),
        ac.trim(),
        load.split_whitespace().next().unwrap_or("unknown")
    )
}

fn peak_rss(pid: &str) -> Option<usize> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn server_peak_rss() -> Option<usize> {
    fs::read_dir("/proc/self/task")
        .ok()?
        .flatten()
        .filter_map(|task| fs::read_to_string(task.path().join("children")).ok())
        .flat_map(|children| {
            children
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter_map(|pid| peak_rss(&pid))
        .max()
}

#[test]
fn everyday_fixture_parses_in_daemon_benchmark_and_sha_helper_reads_file() {
    let items = parse_everyday(EVERYDAY);
    assert!(items.len() >= 70);
    let temp = tempfile::NamedTempFile::new().unwrap();
    fs::write(temp.path(), b"gram-bench").unwrap();
    let (size, hash) = file_size_and_sha256(temp.path()).unwrap();
    assert_eq!(size, 10);
    assert_eq!(hash.len(), 64);
}
