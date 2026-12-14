use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

use futures::TryStreamExt;
use gram::provider::local::{Asset, LocalAssets, LocalProvider, ProcessLauncher};
use gram_core::{
    Correction, CorrectionEngine, CorrectionError, CorrectionPipeline, Corrector, HoldReason,
    diff_llm_corrections, engines::proofbird::Proofbird, hold_back_unwanted, logline::Flow,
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

struct BenchHarness {
    engine: String,
    model_label: String,
    local_engine: bool,
    config: SharedConfig,
    corrector: RoutedCorrector,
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
    let corrector = RoutedCorrector::new(
        fast,
        config.clone(),
        ConfiguredRewriter::from_snapshot(config.clone(), local),
    );
    println!(
        "{engine} ({model_label}): cold load {:.2} ms",
        load_start.elapsed().as_secs_f64() * 1_000.0
    );

    BenchHarness {
        engine,
        model_label,
        local_engine,
        config,
        corrector,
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
        let (output, was_rejected) = check(&harness.corrector, &item.input).await;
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
    let mut warm_ms = Vec::new();
    let mut answers = SavedAnswers::from_env();
    let mut unfiltered = CorpusReport::default();
    let mut held_back: BTreeMap<HoldReason, usize> = BTreeMap::new();
    for (index, row) in items.iter().enumerate() {
        let start = Instant::now();
        let input = &row.item.input;
        let (output, was_rejected) = if harness.local_engine {
            let edits = answers
                .get(&harness, input)
                .await
                .and_then(|answer| diff_llm_corrections(input, &answer, &HashSet::new()));
            let (full, rejected) = apply(input, edits.clone());
            unfiltered.record(row, &full, rejected);
            let sorted = edits.map(|edits| hold_back_unwanted(input, edits));
            for (reason, _) in sorted.iter().flat_map(|sorted| &sorted.held_back) {
                *held_back.entry(*reason).or_default() += 1;
            }
            apply(input, sorted.map(|sorted| sorted.apply))
        } else {
            check(&harness.corrector, input).await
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
        let (output, was_rejected) = check(&harness.corrector, input).await;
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
        let (output, was_rejected) = check(&harness.corrector, input).await;
        rejected += usize::from(was_rejected);
        probe_fixed += usize::from(output == reference);
        probe_wrong += usize::from(output != input && output != reference);
    }
    let trap_texts: Vec<String> = serde_json::from_str(TRAPS).unwrap();
    for input in &trap_texts {
        let (output, was_rejected) = check(&harness.corrector, input).await;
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
                let (_, was_rejected) = check(&harness.corrector, input).await;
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

async fn check(corrector: &impl Corrector, input: &str) -> (String, bool) {
    apply(input, corrector.correct(input).try_collect().await)
}

fn apply(input: &str, result: Result<Vec<Correction>, CorrectionError>) -> (String, bool) {
    let mut edits = match result {
        Ok(edits) => edits,
        Err(CorrectionError::InvalidOutput) => return (input.to_owned(), true),
        Err(error) => panic!("Correction failed: {error:?}"),
    };
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut output = input.to_owned();
    for edit in edits.into_iter().rev() {
        output.replace_range(edit.range, &edit.replacement);
    }
    (output, false)
}

/// The model's raw answers, in the file named by `GRAM_BENCH_ANSWERS`. A missing file is written
/// and an existing one is replayed, so two versions of the checks see the same answers. The file
/// holds the corpus text: keep it outside the repository.
struct SavedAnswers {
    path: Option<PathBuf>,
    saved: HashMap<String, Option<String>>,
}

impl SavedAnswers {
    fn from_env() -> Self {
        let path = env::var_os("GRAM_BENCH_ANSWERS").map(PathBuf::from);
        let saved = match path.as_ref().map(fs::read_to_string) {
            Some(Ok(text)) => serde_json::from_str(&text).unwrap(),
            _ => HashMap::new(),
        };
        Self { path, saved }
    }

    async fn get(
        &mut self,
        harness: &BenchHarness,
        input: &str,
    ) -> Result<String, CorrectionError> {
        if let Some(answer) = self.saved.get(input) {
            return answer.clone().ok_or(CorrectionError::InvalidOutput);
        }
        let answer = match harness
            .corrector
            .llm_answer(harness.config.get(), input, Flow::Fix)
            .await
        {
            Ok(answer) => Some(answer),
            Err(CorrectionError::InvalidOutput) => None,
            Err(error) => panic!("Correction failed: {error:?}"),
        };
        if let Some(path) = &self.path {
            self.saved.insert(input.to_owned(), answer.clone());
            fs::write(path, serde_json::to_string(&self.saved).unwrap()).unwrap();
        }
        answer.ok_or(CorrectionError::InvalidOutput)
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
