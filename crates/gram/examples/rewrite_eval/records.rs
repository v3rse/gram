//! Runs a Rewriter over the grid of passages and tones, and keeps the denominator honest.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::Path,
    time::Duration,
};

use futures::StreamExt;
use gram_core::{RewriteError, Rewriter, Tone};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, timeout};

use crate::fixtures::{self, FixtureSet, Task, tone_named};

pub const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Text arrived and the stream ended cleanly.
    Ok,
    /// An error before any text.
    Failed,
    /// Some text, then an error or the deadline.
    Incomplete,
    /// The stream ended cleanly without text.
    Empty,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub task: String,
    pub tone: String,
    pub status: Status,
    pub error: Option<String>,
    pub text: String,
    pub first_text_ms: Option<u64>,
    pub complete_ms: u64,
}

impl Record {
    fn same_answer(&self, other: &Self) -> bool {
        (&self.status, &self.error, &self.text) == (&other.status, &other.error, &other.text)
    }
}

/// Everything a later reader needs to know the run was frozen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub set: String,
    pub fixture_sha256: String,
    pub tasks: usize,
    pub tones: Vec<String>,
    pub provider: String,
    pub model: String,
    pub prompt_label: String,
    pub prompt_source_sha256: String,
    pub deadline_secs: u64,
    pub seed: u64,
    pub settings: BTreeMap<String, String>,
}

fn error_label(error: RewriteError) -> &'static str {
    match error {
        RewriteError::Unavailable => "unavailable",
        RewriteError::Timeout => "timeout",
        RewriteError::Auth => "auth",
        RewriteError::KeyStore(_) => "key_store",
        RewriteError::RateLimited => "rate_limited",
        RewriteError::BadOutput => "bad_output",
    }
}

/// One request, timed from the call to the first non-blank text and to the end.
pub async fn request(
    provider: &dyn Rewriter,
    task: &Task,
    tone: Tone,
    deadline: Duration,
) -> Record {
    let started = Instant::now();
    let mut stream = provider.rewrite(task.text.clone(), tone);
    let mut text = String::new();
    let mut first = None;
    let mut error = None;
    let finished = timeout(deadline, async {
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => {
                    if first.is_none() && !chunk.trim().is_empty() {
                        first = Some(started.elapsed().as_millis() as u64);
                    }
                    text.push_str(&chunk);
                }
                Err(failure) => {
                    error = Some(error_label(failure));
                    break;
                }
            }
        }
    })
    .await;
    let complete_ms = started.elapsed().as_millis() as u64;
    if finished.is_err() {
        error = Some("deadline");
    }
    let status = match (error, text.trim().is_empty()) {
        (Some(_), true) => Status::Failed,
        (Some(_), false) => Status::Incomplete,
        (None, true) => Status::Empty,
        (None, false) => Status::Ok,
    };
    Record {
        task: task.id.clone(),
        tone: tone.label().into(),
        status,
        error: error.map(str::to_owned),
        text,
        first_text_ms: first,
        complete_ms,
    }
}

/// Every passage with every tone, in a fixed order, one request at a time.
pub async fn run_grid(
    provider: &dyn Rewriter,
    tasks: &[Task],
    deadline: Duration,
    mut progress: impl FnMut(&Record),
) -> Vec<Record> {
    let mut records = Vec::new();
    for task in tasks {
        for tone in Tone::ALL {
            let record = request(provider, task, tone, deadline).await;
            progress(&record);
            records.push(record);
        }
    }
    records
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Ok,
    Failed,
    Incomplete,
    Empty,
    Missing,
    /// Two or more different answers for one passage and tone.
    Conflict,
}

#[derive(Clone, Debug)]
pub enum Cell {
    Answered(Record),
    Missing,
    Conflict(Vec<Record>),
}

#[derive(Clone, Debug)]
pub struct Slot {
    pub task: String,
    pub tone: Tone,
    pub cell: Cell,
}

impl Slot {
    pub fn category(&self) -> Category {
        match &self.cell {
            Cell::Answered(record) => match record.status {
                Status::Ok => Category::Ok,
                Status::Failed => Category::Failed,
                Status::Incomplete => Category::Incomplete,
                Status::Empty => Category::Empty,
            },
            Cell::Missing => Category::Missing,
            Cell::Conflict(_) => Category::Conflict,
        }
    }

    pub fn record(&self) -> Option<&Record> {
        match &self.cell {
            Cell::Answered(record) => Some(record),
            _ => None,
        }
    }

    /// The answer a reviewer may rate: complete, non-blank, not conflicting.
    pub fn answer(&self) -> Option<&Record> {
        self.record().filter(|record| record.status == Status::Ok)
    }
}

#[derive(Debug)]
pub struct Reconciled {
    /// Always passages times tones, whatever the file holds.
    pub slots: Vec<Slot>,
    /// Records for a passage or tone this set does not have. Outside the denominator.
    pub unexpected: Vec<Record>,
    /// Extra records with the same task, tone, text, status and error.
    pub duplicates: usize,
}

pub fn reconcile(tasks: &[Task], records: Vec<Record>) -> Reconciled {
    let known: Vec<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
    let mut grouped: HashMap<(String, String), Vec<Record>> = HashMap::new();
    let mut unexpected = Vec::new();
    for record in records {
        if known.contains(&record.task.as_str()) && tone_named(&record.tone).is_some() {
            grouped
                .entry((record.task.clone(), record.tone.clone()))
                .or_default()
                .push(record);
        } else {
            unexpected.push(record);
        }
    }
    let mut slots = Vec::new();
    let mut duplicates = 0;
    for task in tasks {
        for tone in Tone::ALL {
            let cell = match grouped.remove(&(task.id.clone(), tone.label().to_owned())) {
                None => Cell::Missing,
                Some(group) => {
                    let mut distinct: Vec<Record> = Vec::new();
                    for record in group {
                        if distinct.iter().any(|first| record.same_answer(first)) {
                            duplicates += 1;
                        } else {
                            distinct.push(record);
                        }
                    }
                    if distinct.len() == 1 {
                        Cell::Answered(distinct.swap_remove(0))
                    } else {
                        Cell::Conflict(distinct)
                    }
                }
            };
            slots.push(Slot {
                task: task.id.clone(),
                tone,
                cell,
            });
        }
    }
    Reconciled {
        slots,
        unexpected,
        duplicates,
    }
}

/// A finished run on disk, checked against the fixtures it was made from.
pub struct Run {
    pub manifest: Manifest,
    pub set: FixtureSet,
    pub reconciled: Reconciled,
}

pub fn write_run(dir: &Path, manifest: &Manifest, records: &[Record]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let create = |name: &str| {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name))
            .map_err(|error| {
                format!(
                    "{}: {error} (a baseline is never overwritten; pick a new folder)",
                    dir.join(name).display()
                )
            })
    };
    let mut file = create("manifest.json")?;
    let json = serde_json::to_string_pretty(manifest).map_err(|error| error.to_string())?;
    writeln!(file, "{json}").map_err(|error| error.to_string())?;
    let mut file = create("records.jsonl")?;
    for record in records {
        let line = serde_json::to_string(record).map_err(|error| error.to_string())?;
        writeln!(file, "{line}").map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn open_run(dir: &Path) -> Result<Run, String> {
    let read = |name: &str| {
        fs::read_to_string(dir.join(name))
            .map_err(|error| format!("{}: {error}", dir.join(name).display()))
    };
    let manifest: Manifest = serde_json::from_str(&read("manifest.json")?)
        .map_err(|error| format!("manifest.json: {error}"))?;
    if manifest.schema != SCHEMA {
        return Err(format!(
            "manifest schema {} is not {SCHEMA}",
            manifest.schema
        ));
    }
    let set = fixtures::load(&manifest.set)?;
    if set.sha256 != manifest.fixture_sha256 || set.tasks.len() != manifest.tasks {
        return Err(format!(
            "the {} fixtures changed since this run; replay it with the revision that made it",
            manifest.set
        ));
    }
    if !manifest
        .tones
        .iter()
        .map(String::as_str)
        .eq(Tone::ALL.map(Tone::label))
    {
        return Err("manifest tones do not match the Rewrite evaluation grid".into());
    }
    let mut records = Vec::new();
    for (number, line) in read("records.jsonl")?.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        records.push(
            serde_json::from_str(line)
                .map_err(|error| format!("records.jsonl line {}: {error}", number + 1))?,
        );
    }
    let reconciled = reconcile(&set.tasks, records);
    Ok(Run {
        manifest,
        set,
        reconciled,
    })
}
