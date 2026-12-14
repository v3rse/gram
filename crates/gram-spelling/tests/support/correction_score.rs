use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

use regex::Regex;
use serde_json::Value;

static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\W_]+(?:['’][^\W_]+)*|\S").unwrap());

#[allow(dead_code)]
#[derive(Default)]
pub struct Score {
    pub fixed: usize,
    pub missed: usize,
    pub wrong: usize,
}

#[allow(dead_code)]
impl Score {
    pub fn record(&mut self, input: &str, reference: &str, output: &str) {
        self.record_accept(input, &[reference], output);
    }

    pub fn record_accept(&mut self, input: &str, references: &[&str], output: &str) {
        let input = tokens(input);
        let actual = edits(&input, &tokens(output));
        let (fixed, missed, wrong) = references
            .iter()
            .map(|reference| {
                let expected = edits(&input, &tokens(reference));
                (
                    expected.intersection(&actual).count(),
                    expected.difference(&actual).count(),
                    actual.difference(&expected).count(),
                )
            })
            .min_by_key(|&(fixed, missed, wrong)| (missed + wrong, usize::MAX - fixed))
            .unwrap();
        self.fixed += fixed;
        self.missed += missed;
        self.wrong += wrong;
    }

    pub fn record_sample(&mut self, sample: &Value, output: &str) {
        let input = sample["input"].as_str().unwrap();
        if let Some(accept) = sample["accept"].as_array() {
            let references: Vec<&str> = accept.iter().map(|v| v.as_str().unwrap()).collect();
            self.record_accept(input, &references, output);
        } else {
            let reference = sample["reference"].as_str().unwrap();
            self.record(input, reference, output);
        }
    }
}

pub(crate) fn tokens(text: &str) -> Vec<&str> {
    TOKEN.find_iter(text).map(|token| token.as_str()).collect()
}

pub(crate) type Edit<'a> = (usize, usize, Vec<&'a str>);

pub(crate) fn edits<'a>(input: &[&str], output: &[&'a str]) -> HashSet<Edit<'a>> {
    let mut matched = Vec::new();
    matching_runs(input, output, 0, 0, &mut matched);
    matched.push((input.len(), output.len(), 0));

    let mut edits = HashSet::new();
    let (mut a, mut b) = (0, 0);
    for (next_a, next_b, length) in matched {
        if next_a > a && next_a - a == next_b - b {
            // Adjacent one-for-one substitutions each count as a seeded error.
            for (offset, word) in output[b..next_b].iter().enumerate() {
                edits.insert((a + offset, a + offset + 1, vec![*word]));
            }
        } else if next_a != a || next_b != b {
            edits.insert((a, next_a, output[b..next_b].to_vec()));
        }
        (a, b) = (next_a + length, next_b + length);
    }
    edits
}

// Match longest contiguous runs, with ties going to the earliest input and
// then output position. This preserves the original corpus scorer's alignment.
pub(crate) fn matching_runs(
    input: &[&str],
    output: &[&str],
    left: usize,
    right: usize,
    matches: &mut Vec<(usize, usize, usize)>,
) {
    let mut lengths = vec![0; output.len() + 1];
    let (mut a, mut b, mut size) = (0, 0, 0);
    for (i, source) in input.iter().enumerate() {
        let mut previous = 0;
        for (j, target) in output.iter().enumerate() {
            let length = usize::from(source == target) * (previous + 1);
            previous = std::mem::replace(&mut lengths[j + 1], length);
            if length > size {
                size = length;
                (a, b) = (i + 1 - size, j + 1 - size);
            }
        }
    }
    if size != 0 {
        matching_runs(&input[..a], &output[..b], left, right, matches);
        matches.push((left + a, right + b, size));
        matching_runs(
            &input[a + size..],
            &output[b + size..],
            left + a + size,
            right + b + size,
            matches,
        );
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EverydayKind {
    Error,
    Control,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct EverydayItem {
    pub id: String,
    pub kind: EverydayKind,
    pub category: String,
    pub input: String,
    pub accept: Vec<String>,
}

#[allow(dead_code)]
pub fn parse_everyday(fixture: &str) -> Vec<EverydayItem> {
    let items: Vec<Value> = serde_json::from_str(fixture).unwrap();
    items
        .into_iter()
        .map(|row| {
            let id = row["id"].as_str().unwrap().to_owned();
            let kind = match row["kind"].as_str().unwrap() {
                "error" => EverydayKind::Error,
                "control" => EverydayKind::Control,
                other => panic!("unknown everyday item kind {other:?} in {id}"),
            };
            let category = row["category"].as_str().unwrap().to_owned();
            let input = row["input"].as_str().unwrap().to_owned();
            let accept = row["accept"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect();
            EverydayItem {
                id,
                kind,
                category,
                input,
                accept,
            }
        })
        .collect()
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemOutcome {
    /// Output matched an accepted string (`accept`).
    ExactMatch,
    /// Error item left completely unchanged (`output == input`).
    Missed,
    /// Error item changed, but not to an accepted string.
    WrongOrExtra {
        matched_edits: usize,
        missed_edits: usize,
        extra_edits: usize,
    },
    /// Clean control item was changed.
    ControlChanged { extra_edits: usize },
}

#[allow(dead_code)]
pub fn score_everyday_item(item: &EverydayItem, output: &str) -> ItemOutcome {
    if item.accept.iter().any(|candidate| candidate == output) {
        return ItemOutcome::ExactMatch;
    }
    let in_tokens = tokens(&item.input);
    let out_tokens = tokens(output);
    let actual = edits(&in_tokens, &out_tokens);
    match item.kind {
        EverydayKind::Control => ItemOutcome::ControlChanged {
            extra_edits: actual.len().max(1),
        },
        EverydayKind::Error => {
            if output == item.input {
                return ItemOutcome::Missed;
            }
            let best = item
                .accept
                .iter()
                .map(|reference| {
                    let expected = edits(&in_tokens, &tokens(reference));
                    let matched = expected.intersection(&actual).count();
                    let missed = expected.difference(&actual).count();
                    let extra = actual.difference(&expected).count();
                    (matched, missed, extra)
                })
                .min_by_key(|&(matched, missed, extra)| (missed + extra, usize::MAX - matched))
                .unwrap();
            let (matched_edits, missed_edits, mut extra_edits) = best;
            if missed_edits == 0 && extra_edits == 0 {
                // Output differed from every accepted reference (e.g. spacing), so count it honestly.
                extra_edits = 1;
            }
            ItemOutcome::WrongOrExtra {
                matched_edits,
                missed_edits,
                extra_edits,
            }
        }
    }
}

#[allow(dead_code)]
#[derive(Default, Clone, Debug)]
pub struct CategoryStats {
    pub total: usize,
    pub exact: usize,
    pub missed: usize,
    pub wrong_or_changed: usize,
    pub extra_edits: usize,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct ItemNote {
    pub id: String,
    pub category: String,
    pub kind: EverydayKind,
    pub input: String,
    pub output: String,
    pub outcome: ItemOutcome,
}

#[allow(dead_code)]
#[derive(Default, Debug)]
pub struct EverydayReport {
    pub errors_total: usize,
    pub errors_exact_fixed: usize,
    pub errors_partial: usize,
    pub errors_missed_all: usize,
    pub errors_wrong_or_extra: usize,
    pub target_edits_matched: usize,
    pub target_edits_missed: usize,
    pub error_extra_edits: usize,
    pub controls_total: usize,
    pub controls_unchanged: usize,
    pub controls_changed: usize,
    pub control_extra_edits: usize,
    pub errors_rejected: usize,
    pub controls_rejected: usize,
    pub rejected: usize,
    pub by_category: BTreeMap<String, CategoryStats>,
    pub notes: Vec<ItemNote>,
}

#[allow(dead_code)]
impl EverydayReport {
    pub fn record(&mut self, item: &EverydayItem, output: &str, was_rejected: bool) {
        if was_rejected {
            self.rejected += 1;
            match item.kind {
                EverydayKind::Error => self.errors_rejected += 1,
                EverydayKind::Control => self.controls_rejected += 1,
            }
        }
        let outcome = score_everyday_item(item, output);
        let cat = self.by_category.entry(item.category.clone()).or_default();
        cat.total += 1;

        match item.kind {
            EverydayKind::Error => {
                self.errors_total += 1;
                let in_tokens = tokens(&item.input);
                let expected_count = item
                    .accept
                    .iter()
                    .map(|reference| edits(&in_tokens, &tokens(reference)).len())
                    .min()
                    .unwrap_or(1);
                match &outcome {
                    ItemOutcome::ExactMatch => {
                        self.errors_exact_fixed += 1;
                        self.target_edits_matched += expected_count;
                        cat.exact += 1;
                    }
                    ItemOutcome::Missed => {
                        self.errors_missed_all += 1;
                        self.target_edits_missed += expected_count;
                        cat.missed += 1;
                        self.notes.push(ItemNote {
                            id: item.id.clone(),
                            category: item.category.clone(),
                            kind: item.kind,
                            input: item.input.clone(),
                            output: output.to_owned(),
                            outcome,
                        });
                    }
                    ItemOutcome::WrongOrExtra {
                        matched_edits,
                        missed_edits,
                        extra_edits,
                    } => {
                        self.target_edits_matched += *matched_edits;
                        self.target_edits_missed += *missed_edits;
                        self.error_extra_edits += *extra_edits;
                        if *matched_edits > 0 && *extra_edits == 0 && *missed_edits > 0 {
                            self.errors_partial += 1;
                        } else {
                            self.errors_wrong_or_extra += 1;
                        }
                        cat.wrong_or_changed += 1;
                        cat.extra_edits += *extra_edits;
                        self.notes.push(ItemNote {
                            id: item.id.clone(),
                            category: item.category.clone(),
                            kind: item.kind,
                            input: item.input.clone(),
                            output: output.to_owned(),
                            outcome,
                        });
                    }
                    ItemOutcome::ControlChanged { .. } => unreachable!(),
                }
            }
            EverydayKind::Control => {
                self.controls_total += 1;
                match &outcome {
                    ItemOutcome::ExactMatch => {
                        self.controls_unchanged += 1;
                        cat.exact += 1;
                    }
                    ItemOutcome::ControlChanged { extra_edits } => {
                        self.controls_changed += 1;
                        self.control_extra_edits += *extra_edits;
                        cat.wrong_or_changed += 1;
                        cat.extra_edits += *extra_edits;
                        self.notes.push(ItemNote {
                            id: item.id.clone(),
                            category: item.category.clone(),
                            kind: item.kind,
                            input: item.input.clone(),
                            output: output.to_owned(),
                            outcome,
                        });
                    }
                    ItemOutcome::Missed | ItemOutcome::WrongOrExtra { .. } => unreachable!(),
                }
            }
        }
    }

    pub fn print_summary(&self, label: &str) {
        println!(
            "{label}: errors {}/{} exact fixed ({} partial, {} missed, {} wrong/extra; target edits {} matched, {} missed, {} extra; {} rejected); controls {}/{} unchanged ({} changed, {} extra edits; {} rejected)",
            self.errors_exact_fixed,
            self.errors_total,
            self.errors_partial,
            self.errors_missed_all,
            self.errors_wrong_or_extra,
            self.target_edits_matched,
            self.target_edits_missed,
            self.error_extra_edits,
            self.errors_rejected,
            self.controls_unchanged,
            self.controls_total,
            self.controls_changed,
            self.control_extra_edits,
            self.controls_rejected,
        );
        for (category, stats) in &self.by_category {
            println!(
                "  {category}: {}/{} exact, {} missed, {} changed/wrong, {} extra edits",
                stats.exact, stats.total, stats.missed, stats.wrong_or_changed, stats.extra_edits
            );
        }
        for note in &self.notes {
            match &note.outcome {
                ItemOutcome::Missed => {
                    println!("  MISS [{} | {}]: {}", note.id, note.category, note.input);
                }
                ItemOutcome::WrongOrExtra {
                    matched_edits,
                    missed_edits,
                    extra_edits,
                } => {
                    println!(
                        "  EDIT [{} | {}] (matched={matched_edits} missed={missed_edits} extra={extra_edits}): {:?} -> {:?}",
                        note.id, note.category, note.input, note.output
                    );
                }
                ItemOutcome::ControlChanged { extra_edits } => {
                    println!(
                        "  FALSE_POS [{} | {}] (extra={extra_edits}): {:?} -> {:?}",
                        note.id, note.category, note.input, note.output
                    );
                }
                ItemOutcome::ExactMatch => {}
            }
        }
    }
}
