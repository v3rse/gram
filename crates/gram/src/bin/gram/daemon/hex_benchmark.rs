use std::{fs, path::PathBuf, time::Instant};

use futures::TryStreamExt;
use gram_core::{
    CorrectionEngine, CorrectionError, CorrectionPipeline, Corrector, engines::proofbird::Proofbird,
};
use gram_spelling::SpellingCorrector;
use serde_json::Value;

use super::{correction_score, *};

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

#[tokio::test]
#[ignore = "requires pinned assets and a private runtime directory; see docs/correction-benchmark.md"]
async fn hex_correction_benchmark() {
    // One engine per process so peak RSS and cold start have a fresh process.
    let engine = env::var("GRAM_BENCH_ENGINE").expect("set GRAM_BENCH_ENGINE");
    // The benchmark still measures Proofbird. User profiles migrate "fast" to Local AI.
    let mut snapshot =
        config::parse_snapshot(&format!("[corrections]\nengine = {engine:?}")).unwrap();
    if engine == "fast" {
        snapshot.core.correction_engine = CorrectionEngine::Fast;
    }
    let local_engine = snapshot.core.correction_engine == CorrectionEngine::LocalLlm;
    let hex_engine = snapshot.core.correction_engine == CorrectionEngine::Hex;
    let local = local_engine.then(|| {
        let data = PathBuf::from(env::var_os("GRAM_BENCH_LOCAL_DATA").unwrap());
        let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap());
        let local = LocalProvider::installed_under(data, Some(runtime), SystemClock);
        assert!(
            local.assets().installed(),
            "stage the pinned local Provider assets"
        );
        local
    });
    let config = SharedConfig::new(snapshot);
    let load_start = Instant::now();
    if let Some(local) = &local {
        local.warm_up(None).await.unwrap();
    }
    let fast = if local_engine {
        SharedCorrector::unavailable()
    } else {
        let assets = PathBuf::from(env::var_os("GRAM_PROOFBIRD_DIR").unwrap());
        let runtime = PathBuf::from(env::var_os("GRAM_ONNX_RUNTIME").unwrap());
        let proofbird = Proofbird::load(&assets, &runtime, 6).unwrap();
        SharedCorrector::new(CorrectionPipeline::new(proofbird, SpellingCorrector::new()))
    };
    let corrector = RoutedCorrector::new(
        fast,
        config.clone(),
        ConfiguredRewriter::from_snapshot(config, local),
    );
    if hex_engine {
        corrector.hex().await.unwrap();
    }
    println!(
        "{engine}: cold load {:.2} ms",
        load_start.elapsed().as_secs_f64() * 1_000.0
    );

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
        let output = check(&corrector, input, &mut rejected).await;
        if index == 0 {
            println!(
                "first check {:.2} ms",
                start.elapsed().as_secs_f64() * 1_000.0
            );
        }
        if local_engine {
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
        let output = check(&corrector, input, &mut rejected).await;
        probe_fixed += usize::from(output == reference);
        probe_wrong += usize::from(output != input && output != reference);
    }
    let trap_texts: Vec<String> = serde_json::from_str(TRAPS).unwrap();
    for input in &trap_texts {
        traps += usize::from(check(&corrector, input, &mut rejected).await != *input);
    }
    if !local_engine {
        assert_eq!(rejected, 0, "an offline model returned invalid output");
    }
    println!(
        "seeded {}/{} fixed, {} wrong; probes {probe_fixed}/42 fixed, {probe_wrong} wrong; traps {traps}/{} changed; clean {clean}/{clean_count} changed; Protected text {protected}/{protected_count} changed; {rejected} requests rejected",
        seeds.fixed,
        seeds.fixed + seeds.missed,
        seeds.wrong,
        trap_texts.len()
    );

    let mut elapsed = Vec::new();
    rejected = 0;
    for _ in 0..5 {
        for input in &paragraphs {
            let start = Instant::now();
            check(&corrector, input, &mut rejected).await;
            elapsed.push(start.elapsed().as_secs_f64() * 1_000.0);
        }
    }
    if !local_engine {
        assert_eq!(rejected, 0, "an offline model returned invalid output");
    }
    elapsed.sort_by(f64::total_cmp);
    let n = elapsed.len();
    let p50 = (elapsed[(n - 1) / 2] + elapsed[n / 2]) / 2.0;
    let p95 = elapsed[(n * 95).div_ceil(100) - 1];
    println!(
        "full paragraph ({n}): p50 {p50:.2} ms, p95 {p95:.2} ms; {rejected} requests rejected"
    );
    println!("before {before}; after {}", machine_conditions());
    println!(
        "process peak RSS: {} KiB; server peak RSS: {} KiB",
        peak_rss("self").unwrap_or(0),
        server_peak_rss().unwrap_or(0)
    );
}

fn samples(fixture: &str) -> Vec<Value> {
    serde_json::from_str(fixture).unwrap()
}

async fn check(corrector: &impl Corrector, input: &str, rejected: &mut usize) -> String {
    let result = corrector.correct(input).try_collect::<Vec<_>>().await;
    let mut edits = match result {
        Ok(edits) => edits,
        // A rejected output has no edits. A broken runtime must fail the benchmark.
        Err(CorrectionError::InvalidOutput) => {
            *rejected += 1;
            return input.to_owned();
        }
        Err(error) => panic!("Correction failed: {error:?}"),
    };
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut output = input.to_owned();
    for edit in edits.into_iter().rev() {
        output.replace_range(edit.range, &edit.replacement);
    }
    output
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
