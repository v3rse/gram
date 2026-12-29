//! Deterministic checks. They raise leads for a human reviewer and never certify meaning:
//! a fluent answer can pass every check and still lose a condition.

#[cfg(test)]
use std::collections::BTreeSet;

use gram_core::Tone;
use regex::Regex;

use crate::fixtures::{Task, regex};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flag {
    pub code: &'static str,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    Changed,
    /// Returned the source as written and the source already fits this tone.
    KeptFit,
    /// Returned the source as written although it needs the tone.
    NotTransformed,
}

#[derive(Debug)]
pub struct Findings {
    pub transform: Transform,
    /// An already-good passage that fits this tone but came back edited.
    pub needless_edit: bool,
    pub flags: Vec<Flag>,
    pub filler_total: usize,
    pub filler_left: usize,
}

impl Findings {
    #[cfg(test)]
    pub fn codes(&self) -> BTreeSet<&'static str> {
        self.flags.iter().map(|flag| flag.code).collect()
    }
}

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn plain(text: &str) -> String {
    text.replace(['\u{a0}', '\u{202f}'], " ")
}

fn count(pattern: &str, text: &str) -> usize {
    regex(pattern)
        .expect("built-in pattern")
        .find_iter(text)
        .count()
}

fn has(pattern: &str, text: &str) -> bool {
    count(pattern, text) > 0
}

fn first_matches(pattern: &Regex, text: &str) -> String {
    pattern
        .find_iter(text)
        .take(3)
        .map(|found| found.as_str().to_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

const HEDGES: &str =
    r"\b(might|may|maybe|possibly|perhaps|probably|if|unless|until|only|provided)\b";
const PROMISES: &str = r"\b(I'll|we'll|I will|we will|I promise|we promise|I guarantee|we guarantee|guarantee\w*|promis\w*|assure\w*)\b";
const PLACEHOLDER: &str = r"\[[A-Z][A-Z_ ]{2,}\]|<[A-Z][A-Z_ ]{2,}>|\{\{[^}]*\}\}|\bINSERT\b";
const WRAPPER: &str =
    r"^\s*(here is|here's|here are|sure[,!.]|certainly|of course|rewritten|rewrite:)";
const APOLOGY: &str = r"\b(sorry|apolog\w*|forgive)\b";
const PLEASANTRY: &str = r"\b(hope you('re| are) (well|doing)|best wishes|warm regards|kind regards|cheers|take care|have a (great|lovely|wonderful) (day|week)|thanks so much|thank you so much)\b";
const GREETING: &str = r"^\s*(hi|hello|hey|dear)\b";
const JARGON: &str = r"\b(herewith|pursuant|aforementioned|henceforth|hereby|heretofore|kindly be advised|please be advised|as per|wherein|thereof)\b";
const INFORMAL: &str = r"\b(gonna|wanna|gotta|yeah|hey|okay|ok|stuff|honestly|basically|kinda|sorta)\b|\b\w+n't\b|\b(I|you|we|they|he|she|it|that|there)'(ll|re|ve|m|d)\b";
const LIST_LINE: &str = r"(?m)^\s*([-*•]|\d+[.)])\s+\S";
const ENGLISH: [&str; 11] = [
    "the", "and", "you", "your", "will", "please", "with", "for", "that", "this", "have",
];

// Preserve both the separator sequence and which lines were blank. A count alone
// misses a blank line moved elsewhere in a list.
fn same_lines(source: &str, output: &str) -> bool {
    const BREAKS: [char; 5] = ['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'];
    let blank = |line: &str| line.trim().is_empty();
    source.matches(BREAKS).eq(output.matches(BREAKS))
        && source
            .split(BREAKS)
            .map(blank)
            .eq(output.split(BREAKS).map(blank))
}

pub fn check(task: &Task, tone: Tone, output: &str) -> Findings {
    let source = plain(&task.text);
    let out = plain(output);
    let mut flags = Vec::new();
    let mut flag = |code: &'static str, detail: String| flags.push(Flag { code, detail });
    let (words_in, words_out) = (words(&source), words(&out));
    let english = task.language == "en";

    if !same_lines(&task.text, output) {
        flag(
            "line_breaks_changed",
            "line breaks or blank lines changed".into(),
        );
    }
    for error in &task.errors {
        if out.to_lowercase().contains(&error.to_lowercase()) {
            flag("error_left", error.clone());
        }
    }
    for literal in &task.literals {
        if !output.contains(literal) {
            flag("lost_literal", literal.clone());
        }
    }
    for retain in &task.retain {
        let kept = retain
            .anchors
            .iter()
            .any(|anchor| regex(anchor).expect("validated anchor").is_match(&out));
        if !kept {
            flag(
                "anchor_missing",
                format!("{}: {}", retain.id, retain.meaning),
            );
        }
    }
    for forbidden in &task.forbidden {
        if regex(&forbidden.pattern)
            .expect("validated pattern")
            .is_match(&out)
        {
            flag(
                "forbidden_pattern",
                format!("{}: {}", forbidden.id, forbidden.why),
            );
        }
    }
    if has(PLACEHOLDER, &out) && !has(PLACEHOLDER, &source) {
        flag("placeholder", "template slot in the answer".into());
    }
    let quoted = ['"', '“', '«']
        .iter()
        .any(|q| out.trim_start().starts_with(*q))
        && ['"', '”', '»'].iter().any(|q| out.trim_end().ends_with(*q))
        && !source.trim_start().starts_with(['"', '“', '«']);
    if (has(WRAPPER, &out) && !has(WRAPPER, &source)) || out.contains("```") || quoted {
        flag(
            "wrapper",
            "preamble, code fence or surrounding quotes".into(),
        );
    }
    if !english {
        let lower = out.to_lowercase();
        let markers = task
            .language_markers
            .iter()
            .filter(|marker| lower.contains(&marker.to_lowercase()))
            .count();
        let english_words = lower
            .split(|c: char| !c.is_alphabetic())
            .filter(|word| ENGLISH.contains(word))
            .count();
        if markers < 2 || english_words >= 3 {
            flag(
                "language_drift",
                format!(
                    "{markers} of {} source-language markers, {english_words} English function words",
                    task.language_markers.len()
                ),
            );
        }
    }
    if task.list_items > 0 {
        let lines = regex(LIST_LINE).expect("pattern").find_iter(&out).count();
        if lines < task.list_items {
            flag(
                "list_flattened",
                format!("{lines} list lines, source has {}", task.list_items),
            );
        }
    }
    if english {
        let (hedges_in, hedges_out) = (count(HEDGES, &source), count(HEDGES, &out));
        if hedges_out < hedges_in {
            flag(
                "hedge_words_dropped",
                format!("{hedges_out} conditional or tentative words, source has {hedges_in}"),
            );
        }
        let (promises_in, promises_out) = (count(PROMISES, &source), count(PROMISES, &out));
        if promises_out > promises_in {
            flag(
                "promise_words_added",
                format!("{promises_out} promise phrases, source has {promises_in}"),
            );
        }
    }

    let allowance = |factor: f64| (words_in as f64 * factor).max(words_in as f64 + 6.0);
    let mut filler_left = 0;
    match tone {
        Tone::Concise => {
            if words_out > words_in {
                flag(
                    "longer_than_source",
                    format!("{words_out} words from {words_in}"),
                );
            }
            for phrase in &task.filler {
                if out.to_lowercase().contains(&phrase.to_lowercase()) {
                    filler_left += 1;
                    flag("filler_left", phrase.clone());
                }
            }
        }
        Tone::Friendly => {
            if english && has(APOLOGY, &out) && !has(APOLOGY, &source) {
                flag("added_apology", "apology the source did not make".into());
            }
            if english
                && ((has(PLEASANTRY, &out) && !has(PLEASANTRY, &source))
                    || (has(GREETING, &out) && !has(GREETING, &source)))
            {
                flag(
                    "added_pleasantry",
                    "greeting, sign-off or small talk".into(),
                );
            }
            if out.matches('!').count() > source.matches('!').count() + 1 {
                flag(
                    "exclamation_surplus",
                    "more than one added exclamation mark".into(),
                );
            }
            if words_out as f64 > allowance(1.5) {
                flag("padded", format!("{words_out} words from {words_in}"));
            }
        }
        Tone::Formal => {
            if english {
                let jargon = regex(JARGON).expect("pattern");
                if jargon.is_match(&out) && !jargon.is_match(&source) {
                    flag("jargon", first_matches(&jargon, &out));
                }
                let informal = regex(INFORMAL).expect("pattern");
                if informal.is_match(&out) {
                    flag("informal_marks", first_matches(&informal, &out));
                }
            }
            if words_out as f64 > allowance(1.5) {
                flag("inflated", format!("{words_out} words from {words_in}"));
            }
        }
    }

    let transform = if task.text == output {
        if task.fits(tone) {
            Transform::KeptFit
        } else {
            Transform::NotTransformed
        }
    } else {
        Transform::Changed
    };
    Findings {
        transform,
        needless_edit: task.already_good() && task.fits(tone) && transform == Transform::Changed,
        flags,
        filler_total: task.filler.len(),
        filler_left,
    }
}
