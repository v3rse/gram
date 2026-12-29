//! Offline evaluation of Rewrite on matched passages: does an answer keep the meaning, and could a
//! writer send it as written? See `docs/rewrite-evaluation.md`.
//!
//! ```sh
//! cargo run -p gram --example rewrite_eval -- run --provider echo --out "$tmp/baseline"
//! ```
//!
//! The default path makes no network call. `--provider local` runs the installed local model on
//! this computer, only when asked, and never downloads anything.

mod blind;
mod checks;
mod fixtures;
mod records;
mod report;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use futures::StreamExt;
use gram_core::{RewriteStream, Rewriter, Tone};

use records::{Manifest, SCHEMA};

const USAGE: &str = "\
usage: rewrite_eval <command> [options]

  run          --out DIR --provider echo|local [--set development|paragraphs|confirmation] [--seed N]
               [--deadline-secs N] [--prompt-label TEXT]
               local also needs --data DIR --runtime-dir DIR
  blind        --run DIR                          write blind/ (answers without tone or provider)
  report       --run DIR [--ratings FILE] [--allow-partial]
  pair         --baseline DIR --candidate DIR --out DIR [--seed N]
  pair-report  --pair DIR --ratings FILE [--allow-partial]
";

const DEFAULT_SEED: u64 = 220;
/// The request deadline Rewrite itself uses.
const DEFAULT_DEADLINE_SECS: u64 = 30;
/// The shared Rewrite instructions live in this file, so its hash pins the prompts.
#[cfg(target_os = "linux")]
const PROMPT_SOURCE: &[u8] = include_bytes!("../../src/provider/completion.rs");

struct Args {
    values: HashMap<String, String>,
    flags: HashSet<String>,
}

impl Args {
    fn parse(raw: &[String], valued: &[&str], flags: &[&str]) -> Result<Self, String> {
        let (mut values, mut set) = (HashMap::new(), HashSet::new());
        let mut iter = raw.iter();
        while let Some(arg) = iter.next() {
            let name = arg
                .strip_prefix("--")
                .ok_or(format!("unexpected argument {arg:?}"))?;
            if flags.contains(&name) {
                set.insert(name.to_owned());
            } else if valued.contains(&name) {
                let value = iter.next().ok_or(format!("--{name} needs a value"))?;
                values.insert(name.to_owned(), value.clone());
            } else {
                return Err(format!("unknown option --{name}"));
            }
        }
        Ok(Self { values, flags: set })
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    fn require(&self, name: &str) -> Result<&str, String> {
        self.get(name).ok_or(format!("--{name} is required"))
    }

    fn path(&self, name: &str) -> Result<PathBuf, String> {
        self.require(name).map(PathBuf::from)
    }

    fn number(&self, name: &str, default: u64) -> Result<u64, String> {
        self.get(name).map_or(Ok(default), |text| {
            text.parse()
                .map_err(|_| format!("--{name} must be a whole number"))
        })
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
}

/// Returns each passage as written. A null baseline: it proves the harness and shows what an
/// answer that changes nothing looks like in every report.
struct Echo;

impl Rewriter for Echo {
    fn rewrite(&self, text: String, _tone: Tone) -> RewriteStream<'_> {
        futures::stream::once(async move { Ok(text) }).boxed()
    }
}

struct ProviderInfo {
    provider: String,
    model: String,
    prompt_label: String,
    prompt_source_sha256: String,
    settings: BTreeMap<String, String>,
}

#[cfg(target_os = "linux")]
mod local {
    use super::*;
    use gram::{
        SystemClock,
        provider::local::{DEFAULT_IDLE, LocalAssets, LocalProvider},
    };
    use std::{fs, io, os::unix::fs::symlink};

    struct Local {
        provider: LocalProvider<SystemClock>,
        _assets: tempfile::TempDir,
    }

    impl Rewriter for Local {
        fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
            self.provider.rewrite(Some(DEFAULT_IDLE), text, tone)
        }
    }

    impl Drop for Local {
        fn drop(&mut self) {
            self.provider.supervisor().stop();
        }
    }

    fn copy_runtime(source: &Path, destination: &Path) -> io::Result<()> {
        fs::create_dir_all(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let target = destination.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                symlink(fs::read_link(entry.path())?, target)?;
            } else if kind.is_dir() {
                copy_runtime(&entry.path(), &target)?;
            } else if kind.is_file() {
                fs::copy(entry.path(), target)?;
            } else {
                return Err(io::Error::other("unsupported file in the local runtime"));
            }
        }
        Ok(())
    }

    fn stage_assets(source: &LocalAssets, destination: &LocalAssets) -> io::Result<()> {
        let model = destination.model_path();
        fs::create_dir_all(model.parent().expect("pinned model has a directory"))?;
        fs::copy(source.model_path(), model)?;
        copy_runtime(
            source
                .server_binary()
                .parent()
                .expect("pinned runtime has a directory"),
            destination
                .server_binary()
                .parent()
                .expect("pinned runtime has a directory"),
        )
    }

    #[test]
    fn integrity_failure_removes_only_the_staged_copy() {
        use gram::provider::local::Asset;

        let scratch = tempfile::tempdir().unwrap();
        let assets = |dir: &str| {
            let root = scratch.path().join(dir);
            let pin = Asset {
                url: String::new(),
                size: 3,
                sha256: fixtures::sha256_hex(b"pin"),
            };
            LocalAssets::new(root.join("model"), root.join("runtime"), pin.clone(), pin)
        };
        let source = assets("source");
        let staged = assets("staged");
        let runtime = source.server_binary();
        fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        fs::write(&runtime, b"bin").unwrap();
        fs::write(source.model_path(), b"bad").unwrap();

        stage_assets(&source, &staged).unwrap();
        assert_eq!(fs::read(staged.server_binary()).unwrap(), b"bin");
        assert!(!staged.verify_model());
        assert!(!staged.model_path().exists());
        assert_eq!(fs::read(source.model_path()).unwrap(), b"bad");
    }

    pub async fn provider(args: &Args) -> Result<(Box<dyn Rewriter>, ProviderInfo), String> {
        let data = args.path("data")?;
        let assets = LocalAssets::try_pinned(&data)?;
        if !assets.installed() {
            return Err("the local model and runtime must already be installed under --data. This tool never downloads".into());
        }
        let runtime = args.path("runtime-dir")?;
        let staged = tempfile::tempdir_in(&runtime)
            .map_err(|error| format!("could not create a private asset directory: {error}"))?;
        let copies = LocalAssets::try_pinned(staged.path())?;
        // The production integrity check can remove damaged assets. Give it only copies.
        stage_assets(&assets, &copies)
            .map_err(|error| format!("could not stage local assets: {error}"))?;
        if !copies.installed() {
            return Err("the staged model or runtime is incomplete".into());
        }
        let binary = copies.server_binary();
        let runtime_manifest = binary.with_file_name(".gram-runtime.json");
        let runtime_pin = fs::read(runtime_manifest)
            .map_err(|error| format!("could not read the staged runtime manifest: {error}"))?;
        let model = copies
            .model_path()
            .strip_prefix(staged.path().join("rewrite/models"))
            .map_err(|error| format!("could not identify the staged model: {error}"))?
            .display()
            .to_string();
        let provider =
            LocalProvider::installed_under(staged.path().into(), Some(runtime), SystemClock);
        let started = std::time::Instant::now();
        provider
            .warm_up(Some(DEFAULT_IDLE))
            .await
            .map_err(|error| format!("the local server did not start: {error:?}"))?;
        eprintln!(
            "local server ready in {:.1} s",
            started.elapsed().as_secs_f64()
        );
        let settings = BTreeMap::from([
            (
                "temperature".into(),
                "0.0 (the local provider's greedy default)".into(),
            ),
            (
                "runtime_manifest_sha256".into(),
                fixtures::sha256_hex(&runtime_pin),
            ),
            (
                "launcher_source_sha256".into(),
                fixtures::sha256_hex(include_bytes!("../../src/provider/local/server.rs")),
            ),
        ]);
        Ok((
            Box::new(Local {
                provider,
                _assets: staged,
            }),
            ProviderInfo {
                provider: "local".into(),
                model,
                prompt_label: args.get("prompt-label").unwrap_or("production").into(),
                prompt_source_sha256: fixtures::sha256_hex(PROMPT_SOURCE),
                settings,
            },
        ))
    }
}

async fn build_provider(args: &Args) -> Result<(Box<dyn Rewriter>, ProviderInfo), String> {
    match args.require("provider")? {
        "echo" => Ok((
            Box::new(Echo),
            ProviderInfo {
                provider: "echo".into(),
                model: "none".into(),
                prompt_label: "none".into(),
                prompt_source_sha256: "none".into(),
                settings: BTreeMap::new(),
            },
        )),
        #[cfg(target_os = "linux")]
        "local" => local::provider(args).await,
        #[cfg(not(target_os = "linux"))]
        "local" => Err("the local provider run is Linux-only for now".into()),
        other => Err(format!("unknown provider {other:?}; use echo or local")),
    }
}

async fn run_command(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(
        raw,
        &[
            "out",
            "provider",
            "set",
            "seed",
            "deadline-secs",
            "prompt-label",
            "data",
            "runtime-dir",
        ],
        &[],
    )?;
    let set = fixtures::load(args.get("set").unwrap_or("development"))?;
    let out = args.path("out")?;
    if out.join("manifest.json").exists() {
        return Err(format!(
            "{} already holds a run; a baseline is never overwritten",
            out.display()
        ));
    }
    let seed = args.number("seed", DEFAULT_SEED)?;
    let deadline = args.number("deadline-secs", DEFAULT_DEADLINE_SECS)?;
    let (provider, info) = build_provider(&args).await?;
    let total = set.tasks.len() * Tone::ALL.len();
    let mut done = 0;
    let records = records::run_grid(
        provider.as_ref(),
        &set.tasks,
        Duration::from_secs(deadline),
        |record| {
            done += 1;
            eprintln!(
                "[{done}/{total}] {} {} {:?}",
                record.task, record.tone, record.status
            );
        },
    )
    .await;
    let manifest = Manifest {
        schema: SCHEMA,
        set: set.set.clone(),
        fixture_sha256: set.sha256.clone(),
        tasks: set.tasks.len(),
        tones: Tone::ALL
            .iter()
            .map(|tone| tone.label().to_owned())
            .collect(),
        provider: info.provider,
        model: info.model,
        prompt_label: info.prompt_label,
        prompt_source_sha256: info.prompt_source_sha256,
        deadline_secs: deadline,
        seed,
        settings: info.settings,
    };
    records::write_run(&out, &manifest, &records)?;
    println!("wrote {total} records to {}", out.display());
    Ok(())
}

fn blind_command(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(raw, &["run"], &[])?;
    let dir = args.path("run")?;
    let run = records::open_run(&dir)?;
    let count = blind::write_blind(&dir, &run)?;
    println!(
        "wrote {count} anonymous answers to {}. Rate blind/ratings.template.jsonl. Keep blind/key.json closed until you finish.",
        dir.join("blind").display()
    );
    Ok(())
}

fn report_command(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(raw, &["run", "ratings"], &["allow-partial"])?;
    let dir = args.path("run")?;
    let run = records::open_run(&dir)?;
    let text = match args.get("ratings") {
        None => report::run_report(&run, None, args.flag("allow-partial"))?,
        Some(path) => {
            let key = blind::read_key(&dir, &run)?;
            let ratings = blind::read_ratings(Path::new(path), &key)?;
            report::run_report(&run, Some((&key, &ratings)), args.flag("allow-partial"))?
        }
    };
    println!("{text}");
    Ok(())
}

fn pair_command(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(raw, &["baseline", "candidate", "out", "seed"], &[])?;
    let baseline = records::open_run(&args.path("baseline")?)?;
    let candidate = records::open_run(&args.path("candidate")?)?;
    let (items, key) =
        blind::plan_pairs(&baseline, &candidate, args.number("seed", DEFAULT_SEED)?)?;
    let out = args.path("out")?;
    blind::write_pairs(&out, &items, &key)?;
    println!(
        "{} pairs to review, {} identical ties, {} unavailable. Rate {}.",
        items.len(),
        key.identical.len(),
        key.unavailable.len(),
        out.join("pair-ratings.template.jsonl").display()
    );
    Ok(())
}

fn pair_report_command(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(raw, &["pair", "ratings"], &["allow-partial"])?;
    let key = blind::read_pair_key(&args.path("pair")?)?;
    let ratings = blind::read_pair_ratings(&args.path("ratings")?, &key)?;
    println!(
        "{}",
        report::pair_report(&key, &ratings, args.flag("allow-partial"))?
    );
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let result = match raw.split_first() {
        Some((command, rest)) => match command.as_str() {
            "run" => run_command(rest).await,
            "blind" => blind_command(rest),
            "report" => report_command(rest),
            "pair" => pair_command(rest),
            "pair-report" => pair_report_command(rest),
            _ => Err(format!("unknown command {command:?}")),
        },
        None => Err("missing command".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("rewrite_eval: {message}\n\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}
