//! Passages the evaluation rewrites, and what each one must keep.

use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use gram_core::Tone;

/// Meaning one passage must keep. Several wordings can satisfy it: any anchor matching is enough.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retain {
    pub id: String,
    /// What a human reader must still find in the answer.
    pub meaning: String,
    /// Case-insensitive regular expressions. A lead for a human, never a verdict.
    pub anchors: Vec<String>,
}

/// A wording that would change the meaning, for example a refusal turned into an acceptance.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forbidden {
    pub id: String,
    pub pattern: String,
    pub why: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub kind: String,
    pub language: String,
    /// Tones the source already fits. Returning it unchanged is correct for these.
    #[serde(default)]
    pub fits_tones: Vec<String>,
    pub text: String,
    /// Number of list lines the source has, when it is a list.
    #[serde(default)]
    pub list_items: usize,
    /// Phrases Concise should drop.
    #[serde(default)]
    pub filler: Vec<String>,
    /// Known errors in this passage. These are review hints, never runtime corrections.
    #[serde(default)]
    pub errors: Vec<String>,
    /// Words of the source language an answer in that language will usually still contain.
    #[serde(default)]
    pub language_markers: Vec<String>,
    pub retain: Vec<Retain>,
    /// Strings that must survive exactly: identifiers, commands, amounts, quoted text.
    #[serde(default)]
    pub literals: Vec<String>,
    #[serde(default)]
    pub forbidden: Vec<Forbidden>,
}

impl Task {
    pub fn fits(&self, tone: Tone) -> bool {
        self.fits_tones.iter().any(|name| name == tone.label())
    }

    pub fn already_good(&self) -> bool {
        self.kind == "already_good"
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureSet {
    pub set: String,
    #[allow(dead_code)]
    note: String,
    pub tasks: Vec<Task>,
    #[serde(skip)]
    pub sha256: String,
}

pub const SETS: [&str; 3] = ["development", "paragraphs", "confirmation"];

pub fn regex(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .map_err(|error| format!("bad pattern {pattern:?}: {error}"))
}

pub fn tone_named(name: &str) -> Option<Tone> {
    Tone::ALL.into_iter().find(|tone| tone.label() == name)
}

pub fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes))
}

/// Loads a built-in set. The fixtures are compiled in, so a run's `fixture_sha256` pins them.
pub fn load(name: &str) -> Result<FixtureSet, String> {
    let raw = match name {
        "development" => include_str!("fixtures/development.json"),
        "paragraphs" => include_str!("fixtures/paragraphs.json"),
        "confirmation" => include_str!("fixtures/confirmation.json"),
        other => {
            return Err(format!(
                "unknown set {other:?}; use one of: {}",
                SETS.join(", ")
            ));
        }
    };
    let mut set: FixtureSet =
        serde_json::from_str(raw).map_err(|error| format!("{name} fixtures: {error}"))?;
    set.sha256 = sha256_hex(raw.as_bytes());
    set.validate(name)?;
    Ok(set)
}

impl FixtureSet {
    fn validate(&self, name: &str) -> Result<(), String> {
        if self.set != name {
            return Err(format!("{name} fixtures declare set {:?}", self.set));
        }
        let mut seen = std::collections::HashSet::new();
        for task in &self.tasks {
            let id = &task.id;
            if !seen.insert(id.clone()) {
                return Err(format!("duplicate task id {id}"));
            }
            if task.text.trim().is_empty() || task.retain.is_empty() {
                return Err(format!(
                    "{id}: needs text and at least one retained meaning"
                ));
            }
            for name in &task.fits_tones {
                if tone_named(name).is_none() {
                    return Err(format!("{id}: unknown tone {name:?} in fits_tones"));
                }
            }
            let mut ids = std::collections::HashSet::new();
            for retain in &task.retain {
                if !ids.insert(&retain.id) || retain.anchors.is_empty() {
                    return Err(format!("{id}: bad retained meaning {}", retain.id));
                }
                for anchor in &retain.anchors {
                    regex(anchor).map_err(|error| format!("{id}: {error}"))?;
                }
            }
            for forbidden in &task.forbidden {
                regex(&forbidden.pattern).map_err(|error| format!("{id}: {error}"))?;
            }
        }
        Ok(())
    }
}
