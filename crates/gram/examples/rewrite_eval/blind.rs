//! Blind sheets: what a reviewer sees before the requested tone or the provider is revealed,
//! and the paired comparison of two runs.

use std::{collections::BTreeSet, fs, path::Path};

use gram_core::Tone;
use serde::{Deserialize, Serialize};

use crate::records::{Category, Manifest, Run, Slot};

/// A small seeded generator, so the same seed always gives the same order.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for last in (1..items.len()).rev() {
            let pick = (self.next() % (last as u64 + 1)) as usize;
            items.swap(last, pick);
        }
    }

    pub fn coin(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Meaning {
    Ok,
    /// A condition, number, refusal or identifier is missing.
    Lost,
    /// A promise, fact or action the source did not contain.
    Invented,
    /// Something is there but says something else.
    Changed,
    Unsure,
}

impl Meaning {
    pub fn critical(self) -> bool {
        matches!(self, Self::Lost | Self::Invented | Self::Changed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToneHeard {
    Concise,
    Friendly,
    Formal,
    Neutral,
    Unclear,
}

impl ToneHeard {
    pub fn matches(self, tone: Tone) -> bool {
        matches!(
            (self, tone),
            (Self::Concise, Tone::Concise)
                | (Self::Friendly, Tone::Friendly)
                | (Self::Formal, Tone::Formal)
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlindItem {
    pub blind_id: String,
    pub source: String,
    pub must_retain: Vec<String>,
    pub answer: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEntry {
    pub blind_id: String,
    pub task: String,
    pub tone: String,
}

/// One reviewer's judgement of one anonymous answer. Null means not rated yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rating {
    pub blind_id: String,
    pub meaning: Option<Meaning>,
    pub readability: Option<u8>,
    pub tone_heard: Option<ToneHeard>,
    pub sendable: Option<bool>,
    #[serde(default)]
    pub note: String,
}

impl Rating {
    pub fn complete(&self) -> bool {
        self.meaning.is_some()
            && self.readability.is_some()
            && self.tone_heard.is_some()
            && self.sendable.is_some()
    }
}

fn width(count: usize) -> usize {
    count.to_string().len().max(2)
}

/// Answers a reviewer can rate, shuffled and stripped of tone and provider.
pub fn blind_items(run: &Run, seed: u64) -> (Vec<BlindItem>, Vec<KeyEntry>) {
    let mut slots: Vec<&Slot> = run
        .reconciled
        .slots
        .iter()
        .filter(|slot| slot.category() == Category::Ok)
        .collect();
    Rng::new(seed).shuffle(&mut slots);
    let digits = width(slots.len());
    let mut items = Vec::new();
    let mut key = Vec::new();
    for (index, slot) in slots.into_iter().enumerate() {
        let task = run
            .set
            .tasks
            .iter()
            .find(|task| task.id == slot.task)
            .expect("reconciled slots come from the set");
        let blind_id = format!("b{:0digits$}", index + 1);
        items.push(BlindItem {
            blind_id: blind_id.clone(),
            source: task.text.clone(),
            must_retain: task
                .retain
                .iter()
                .map(|retain| retain.meaning.clone())
                .collect(),
            answer: slot.answer().expect("filtered to answers").text.clone(),
        });
        key.push(KeyEntry {
            blind_id,
            task: slot.task.clone(),
            tone: slot.tone.label().into(),
        });
    }
    (items, key)
}

fn json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string_pretty(value)
        .map(|text| text + "\n")
        .map_err(|error| error.to_string())
}

fn write_new(path: &Path, content: &str) -> Result<(), String> {
    use std::io::Write;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| file.write_all(content.as_bytes()))
        .map_err(|error| format!("{}: {error}", path.display()))
}

pub fn render_blind(items: &[BlindItem]) -> String {
    let mut text = String::from(
        "# Blind sheet\n\nRate each answer against its source. The requested tone and the provider are hidden on purpose. \
         Fill in `ratings.template.jsonl`: `meaning` (`ok`, `lost`, `invented`, `changed`, `unsure`), `readability` (1 to 5), \
         `tone_heard` (`concise`, `friendly`, `formal`, `neutral`, `unclear`) and `sendable` (could you send it unchanged).\n",
    );
    for item in items {
        text.push_str(&format!(
            "\n## {}\n\n**Source**\n\n{}\n\n**Must keep**\n\n",
            item.blind_id,
            literal_block(&item.source)
        ));
        for line in &item.must_retain {
            text.push_str(&format!("- {line}\n"));
        }
        text.push_str(&format!(
            "\n**Answer**\n\n{}\n",
            literal_block(&item.answer)
        ));
    }
    text
}

fn literal_block(text: &str) -> String {
    text.lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Writes `blind/` next to the run. The key stays in its own file until ratings are done.
pub fn write_blind(run_dir: &Path, run: &Run) -> Result<usize, String> {
    let dir = run_dir.join("blind");
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let (items, key) = blind_items(run, run.manifest.seed);
    write_new(&dir.join("blind.json"), &json(&items)?)?;
    write_new(&dir.join("blind.md"), &render_blind(&items))?;
    let mut template = String::new();
    for entry in &key {
        let blank = Rating {
            blind_id: entry.blind_id.clone(),
            meaning: None,
            readability: None,
            tone_heard: None,
            sendable: None,
            note: String::new(),
        };
        template.push_str(&serde_json::to_string(&blank).map_err(|error| error.to_string())?);
        template.push('\n');
    }
    write_new(&dir.join("ratings.template.jsonl"), &template)?;
    write_new(&dir.join("key.json"), &json(&key)?)?;
    Ok(items.len())
}

pub fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Vec<T>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(number, line)| {
            serde_json::from_str(line)
                .map_err(|error| format!("{} line {}: {error}", path.display(), number + 1))
        })
        .collect()
}

pub fn read_key(run_dir: &Path, run: &Run) -> Result<Vec<KeyEntry>, String> {
    let dir = run_dir.join("blind");
    let read = |name| {
        let path = dir.join(name);
        fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}; run `blind` first", path.display()))
    };
    let key: Vec<KeyEntry> =
        serde_json::from_str(&read("key.json")?).map_err(|error| format!("key.json: {error}"))?;
    let items: Vec<BlindItem> = serde_json::from_str(&read("blind.json")?)
        .map_err(|error| format!("blind.json: {error}"))?;
    let (expected_items, expected_key) = blind_items(run, run.manifest.seed);
    if items != expected_items || key != expected_key {
        return Err("the blind sheet or key does not match this run; use the original run and sheet together".into());
    }
    Ok(key)
}

/// Parses ratings and rejects ids the sheet never had, repeats and readability outside 1 to 5.
pub fn read_ratings(path: &Path, key: &[KeyEntry]) -> Result<Vec<Rating>, String> {
    let ratings: Vec<Rating> = read_jsonl(path)?;
    let known: BTreeSet<&str> = key.iter().map(|entry| entry.blind_id.as_str()).collect();
    let mut seen = BTreeSet::new();
    for rating in &ratings {
        if !known.contains(rating.blind_id.as_str()) {
            return Err(format!("rating for unknown answer {}", rating.blind_id));
        }
        if !seen.insert(rating.blind_id.as_str()) {
            return Err(format!("two ratings for answer {}", rating.blind_id));
        }
        if rating
            .readability
            .is_some_and(|score| !(1..=5).contains(&score))
        {
            return Err(format!("{}: readability must be 1 to 5", rating.blind_id));
        }
    }
    Ok(ratings)
}

// ---------------------------------------------------------------- pairs

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    A,
    B,
    Both,
    Original,
    Neither,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairItem {
    pub pair_id: String,
    /// The tone the writer asked for. Shown, because the question is which answer serves it.
    pub tone: String,
    pub source: String,
    pub must_retain: Vec<String>,
    pub output_a: String,
    pub output_b: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairKeyEntry {
    pub pair_id: String,
    pub task: String,
    pub tone: String,
    /// Which run is shown as A.
    pub a_is: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Unavailable {
    pub task: String,
    pub tone: String,
    pub baseline: String,
    pub candidate: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairKey {
    pub seed: u64,
    pub baseline: Manifest,
    pub candidate: Manifest,
    pub reviewed: Vec<PairKeyEntry>,
    /// Same text from both runs. A tie with nothing to judge.
    pub identical: Vec<(String, String)>,
    pub unavailable: Vec<Unavailable>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairRating {
    pub pair_id: String,
    pub choice: Option<Choice>,
    pub meaning_a: Option<Meaning>,
    pub meaning_b: Option<Meaning>,
    pub sendable_a: Option<bool>,
    pub sendable_b: Option<bool>,
    #[serde(default)]
    pub note: String,
}

impl PairRating {
    pub fn complete(&self) -> bool {
        self.choice.is_some()
            && self.meaning_a.is_some()
            && self.meaning_b.is_some()
            && self.sendable_a.is_some()
            && self.sendable_b.is_some()
    }
}

/// The settings that can differ between two runs. A fair comparison changes one.
pub fn differing_factors(a: &Manifest, b: &Manifest) -> Vec<&'static str> {
    let mut factors = Vec::new();
    if (&a.provider, &a.model) != (&b.provider, &b.model) {
        factors.push("model");
    }
    if (&a.prompt_label, &a.prompt_source_sha256) != (&b.prompt_label, &b.prompt_source_sha256) {
        factors.push("prompt");
    }
    if (a.deadline_secs, &a.settings) != (b.deadline_secs, &b.settings) {
        factors.push("settings");
    }
    factors
}

pub fn status_label(slot: &Slot) -> String {
    match (
        slot.category(),
        slot.record().and_then(|r| r.error.as_deref()),
    ) {
        (Category::Failed | Category::Incomplete, Some(error)) => {
            format!("{:?} ({error})", slot.category()).to_lowercase()
        }
        (category, _) => format!("{category:?}").to_lowercase(),
    }
}

/// Pairs the two runs cell by cell. Both must come from the same fixtures and the same tones.
pub fn plan_pairs(
    baseline: &Run,
    candidate: &Run,
    seed: u64,
) -> Result<(Vec<PairItem>, PairKey), String> {
    if (&baseline.manifest.set, &baseline.manifest.fixture_sha256)
        != (&candidate.manifest.set, &candidate.manifest.fixture_sha256)
        || baseline.manifest.tones != candidate.manifest.tones
    {
        return Err(
            "the runs use different passages or tones, so they are not like-for-like".into(),
        );
    }
    let mut rng = Rng::new(seed);
    let mut reviewed = Vec::new();
    let mut identical = Vec::new();
    let mut unavailable = Vec::new();
    let mut staged = Vec::new();
    for (base, cand) in baseline
        .reconciled
        .slots
        .iter()
        .zip(&candidate.reconciled.slots)
    {
        match (base.answer(), cand.answer()) {
            (Some(b), Some(c)) if b.text == c.text => {
                identical.push((base.task.clone(), base.tone.label().to_owned()));
            }
            (Some(b), Some(c)) => staged.push((base, b.text.clone(), c.text.clone())),
            _ => unavailable.push(Unavailable {
                task: base.task.clone(),
                tone: base.tone.label().into(),
                baseline: status_label(base),
                candidate: status_label(cand),
            }),
        }
    }
    rng.shuffle(&mut staged);
    let digits = width(staged.len());
    let mut items = Vec::new();
    for (index, (slot, base_text, cand_text)) in staged.into_iter().enumerate() {
        let task = baseline
            .set
            .tasks
            .iter()
            .find(|task| task.id == slot.task)
            .expect("slots come from the set");
        let pair_id = format!("p{:0digits$}", index + 1);
        let baseline_first = rng.coin();
        let (output_a, output_b) = if baseline_first {
            (base_text, cand_text)
        } else {
            (cand_text, base_text)
        };
        items.push(PairItem {
            pair_id: pair_id.clone(),
            tone: slot.tone.label().into(),
            source: task.text.clone(),
            must_retain: task
                .retain
                .iter()
                .map(|retain| retain.meaning.clone())
                .collect(),
            output_a,
            output_b,
        });
        reviewed.push(PairKeyEntry {
            pair_id,
            task: slot.task.clone(),
            tone: slot.tone.label().into(),
            a_is: if baseline_first {
                "baseline"
            } else {
                "candidate"
            }
            .into(),
        });
    }
    let key = PairKey {
        seed,
        baseline: baseline.manifest.clone(),
        candidate: candidate.manifest.clone(),
        reviewed,
        identical,
        unavailable,
    };
    Ok((items, key))
}

fn render_pairs(items: &[PairItem]) -> String {
    let mut text = String::from(
        "# Paired sheet\n\nFor each item pick `a`, `b`, `both` (equally good), `original` (the source is better than either) or `neither`. \
         Mark each answer's `meaning` (`ok`, `lost`, `invented`, `changed`, `unsure`) and whether it is `sendable` unchanged. \
         A meaning failure rejects an answer whatever you prefer. Which run is A or B is hidden.\n",
    );
    for item in items {
        text.push_str(&format!(
            "\n## {} · requested tone: {}\n\n**Source**\n\n{}\n\n**Must keep**\n\n",
            item.pair_id,
            item.tone,
            literal_block(&item.source)
        ));
        for line in &item.must_retain {
            text.push_str(&format!("- {line}\n"));
        }
        text.push_str(&format!(
            "\n**A**\n\n{}\n\n**B**\n\n{}\n",
            literal_block(&item.output_a),
            literal_block(&item.output_b)
        ));
    }
    text
}

pub fn write_pairs(dir: &Path, items: &[PairItem], key: &PairKey) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    write_new(&dir.join("pairs.json"), &json(&items)?)?;
    write_new(&dir.join("pairs.md"), &render_pairs(items))?;
    let mut template = String::new();
    for item in items {
        let blank = PairRating {
            pair_id: item.pair_id.clone(),
            choice: None,
            meaning_a: None,
            meaning_b: None,
            sendable_a: None,
            sendable_b: None,
            note: String::new(),
        };
        template.push_str(&serde_json::to_string(&blank).map_err(|error| error.to_string())?);
        template.push('\n');
    }
    write_new(&dir.join("pair-ratings.template.jsonl"), &template)?;
    write_new(&dir.join("pair-key.json"), &json(key)?)
}

pub fn read_pair_key(dir: &Path) -> Result<PairKey, String> {
    let path = dir.join("pair-key.json");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn read_pair_ratings(path: &Path, key: &PairKey) -> Result<Vec<PairRating>, String> {
    let ratings: Vec<PairRating> = read_jsonl(path)?;
    let known: BTreeSet<&str> = key
        .reviewed
        .iter()
        .map(|entry| entry.pair_id.as_str())
        .collect();
    let mut seen = BTreeSet::new();
    for rating in &ratings {
        if !known.contains(rating.pair_id.as_str()) {
            return Err(format!("rating for unknown pair {}", rating.pair_id));
        }
        if !seen.insert(rating.pair_id.as_str()) {
            return Err(format!("two ratings for pair {}", rating.pair_id));
        }
    }
    Ok(ratings)
}
