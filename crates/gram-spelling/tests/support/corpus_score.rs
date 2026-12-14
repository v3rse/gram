//! Scoring for an external Correction corpus (`GRAM_BENCH_CORPUS`).
//!
//! Sentences from published corpora often hold several errors, carry more than
//! one human reference and mix in letter case. So this report counts edits as
//! well as items, and keeps case-only changes out of every other number. It
//! holds counts only: it never stores or prints text from the corpus.

use std::{
    collections::{BTreeMap, HashSet},
    ops::AddAssign,
};

use serde_json::Value;

use super::correction_score::{
    Edit, EverydayItem, EverydayKind, edits, matching_runs, parse_everyday, tokens,
};

pub struct CorpusItem {
    pub item: EverydayItem,
    pub source: String,
    pub tags: Vec<String>,
}

/// Parses the `everyday.json` format plus a `source` name and optional `tags`.
pub fn parse_corpus(raw: &str) -> Vec<CorpusItem> {
    let rows: Vec<Value> = serde_json::from_str(raw).unwrap();
    let items: Vec<_> = parse_everyday(raw)
        .into_iter()
        .zip(&rows)
        .map(|(item, row)| CorpusItem {
            source: row["source"].as_str().unwrap_or("unknown").to_owned(),
            tags: row["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|tag| tag.as_str().unwrap().to_owned())
                .collect(),
            item,
        })
        .collect();
    for CorpusItem { item, .. } in &items {
        assert!(!item.accept.is_empty(), "{} accepts nothing", item.id);
        let input = fold(&item.input);
        match item.kind {
            EverydayKind::Error => assert!(
                item.accept.iter().all(|reference| fold(reference) != input),
                "every reference of error {} must change more than case",
                item.id
            ),
            EverydayKind::Control => assert!(
                item.accept.iter().all(|reference| *reference == item.input),
                "control {} must accept only its input",
                item.id
            ),
        }
    }
    items
}

/// Case, and curly against straight apostrophes, never decide a match.
fn fold(text: &str) -> String {
    text.to_lowercase().replace(['’', '‘'], "'")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditCounts {
    pub matched: usize,
    pub missed: usize,
    pub extra: usize,
}

impl EditCounts {
    fn compare<T: Eq + std::hash::Hash>(expected: &HashSet<T>, actual: &HashSet<T>) -> Self {
        let matched = expected.intersection(actual).count();
        Self {
            matched,
            missed: expected.len() - matched,
            extra: actual.len() - matched,
        }
    }
}

impl AddAssign for EditCounts {
    fn add_assign(&mut self, other: Self) {
        self.matched += other.matched;
        self.missed += other.missed;
        self.extra += other.extra;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CorpusCounts {
    pub errors: usize,
    /// Output equals one reference, ignoring case.
    pub exact: usize,
    /// At least one wanted edit made, some still missing, nothing else changed.
    pub partial: usize,
    /// Nothing changed except perhaps case.
    pub missed: usize,
    /// At least one edit that the closest reference does not have.
    pub wrong: usize,
    /// Edits with a letter or digit, on error items.
    pub words: EditCounts,
    /// Edits of punctuation alone, on error items.
    pub punctuation: EditCounts,
    /// Extra edits that do not touch any span the closest reference edits.
    pub extra_elsewhere: usize,
    pub controls: usize,
    pub controls_changed: usize,
    pub control_edits: usize,
    /// Case-only edits on error items, against the closest reference.
    pub case: EditCounts,
    /// Controls where case is the only change. Not in `controls_changed`.
    pub controls_case_only: usize,
    /// Case-only edits on all controls.
    pub control_case_edits: usize,
    pub rejected: usize,
}

impl AddAssign for CorpusCounts {
    fn add_assign(&mut self, other: Self) {
        self.errors += other.errors;
        self.exact += other.exact;
        self.partial += other.partial;
        self.missed += other.missed;
        self.wrong += other.wrong;
        self.words += other.words;
        self.punctuation += other.punctuation;
        self.extra_elsewhere += other.extra_elsewhere;
        self.controls += other.controls;
        self.controls_changed += other.controls_changed;
        self.control_edits += other.control_edits;
        self.case += other.case;
        self.controls_case_only += other.controls_case_only;
        self.control_case_edits += other.control_case_edits;
        self.rejected += other.rejected;
    }
}

/// Tokens that changed only in case, as input position and new spelling.
fn case_edits(input: &str, output: &str) -> HashSet<(usize, String)> {
    let (raw_in, raw_out) = (tokens(input), tokens(output));
    let (folded_in, folded_out) = (fold_tokens(&raw_in), fold_tokens(&raw_out));
    let mut runs = Vec::new();
    matching_runs(&refs(&folded_in), &refs(&folded_out), 0, 0, &mut runs);
    let straight = |token: &str| token.replace(['’', '‘'], "'");
    runs.into_iter()
        .flat_map(|(a, b, length)| (0..length).map(move |offset| (a + offset, b + offset)))
        .filter(|&(a, b)| straight(raw_in[a]) != straight(raw_out[b]))
        .map(|(a, b)| (a, straight(raw_out[b])))
        .collect()
}

fn fold_tokens(tokens: &[&str]) -> Vec<String> {
    tokens.iter().map(|token| fold(token)).collect()
}

fn refs(tokens: &[String]) -> Vec<&str> {
    tokens.iter().map(String::as_str).collect()
}

fn is_word(token: &str) -> bool {
    token.contains(char::is_alphanumeric)
}

/// Like `edits`, but splits a span whose sides differ in length. Otherwise a
/// word fixed beside a missing word or full stop would form one edit, and
/// fixing only the word would count as wrong.
fn fine_edits<'a>(input: &[&str], output: &[&'a str]) -> HashSet<Edit<'a>> {
    let mut fine = HashSet::new();
    for (start, end, new) in edits(input, output) {
        let old = &input[start..end];
        if old.len() == new.len()
            || old.is_empty()
            || new.is_empty()
            || old.concat() == new.concat()
        {
            fine.insert((start, end, new));
            continue;
        }
        // Cheapest pairing of old and new tokens. A word never pairs with
        // punctuation, and a pair with a longer shared start is cheaper.
        let pair = |a: &str, b: &str| {
            let shared = a.chars().zip(b.chars()).take_while(|(x, y)| x == y);
            if is_word(a) == is_word(b) {
                19 - shared.count().min(9)
            } else {
                100
            }
        };
        let (rows, columns) = (old.len(), new.len());
        let mut cost = vec![vec![0; columns + 1]; rows + 1];
        for a in (0..=rows).rev() {
            for b in (0..=columns).rev() {
                let mut options = Vec::new();
                if a < rows && b < columns {
                    options.push(pair(old[a], new[b]) + cost[a + 1][b + 1]);
                }
                if a < rows {
                    options.push(10 + cost[a + 1][b]);
                }
                if b < columns {
                    options.push(10 + cost[a][b + 1]);
                }
                cost[a][b] = options.into_iter().min().unwrap_or(0);
            }
        }
        let (mut a, mut b) = (0, 0);
        while a < rows || b < columns {
            if a < rows && b < columns && cost[a][b] == pair(old[a], new[b]) + cost[a + 1][b + 1] {
                if old[a] != new[b] {
                    fine.insert((start + a, start + a + 1, vec![new[b]]));
                }
                (a, b) = (a + 1, b + 1);
            } else if a < rows && cost[a][b] == 10 + cost[a + 1][b] {
                fine.insert((start + a, start + a + 1, Vec::new()));
                a += 1;
            } else {
                // Words inserted at one place stay together.
                let from = b;
                while b < columns
                    && cost[a][b] == 10 + cost[a][b + 1]
                    && is_word(new[b]) == is_word(new[from])
                {
                    b += 1;
                }
                fine.insert((start + a, start + a, new[from..b].to_vec()));
            }
        }
    }
    fine
}

/// Splits edits into those with a letter or digit and those of punctuation alone.
fn split_words<'a>(
    input: &[&str],
    all: &HashSet<Edit<'a>>,
) -> (HashSet<Edit<'a>>, HashSet<Edit<'a>>) {
    let is_word = |tokens: &[&str]| {
        tokens
            .iter()
            .any(|token| token.contains(char::is_alphanumeric))
    };
    all.iter()
        .cloned()
        .partition(|(start, end, new)| is_word(&input[*start..*end]) || is_word(new))
}

pub fn score_corpus_item(item: &EverydayItem, output: &str, rejected: bool) -> CorpusCounts {
    let mut counts = CorpusCounts {
        rejected: usize::from(rejected),
        ..CorpusCounts::default()
    };
    let (input, folded) = (fold(&item.input), fold(output));
    let input_tokens = tokens(&input);
    let actual = fine_edits(&input_tokens, &tokens(&folded));

    if item.kind == EverydayKind::Control {
        counts.controls = 1;
        counts.control_case_edits = case_edits(&item.input, output).len();
        if folded != input {
            counts.controls_changed = 1;
            counts.control_edits = actual.len().max(1);
        } else if counts.control_case_edits > 0 {
            counts.controls_case_only = 1;
        }
        return counts;
    }

    // The closest reference: an exact match first, then the fewest differences.
    let references: Vec<_> = item.accept.iter().map(|text| fold(text)).collect();
    let (best, expected) = references
        .iter()
        .map(|reference| fine_edits(&input_tokens, &tokens(reference)))
        .enumerate()
        .min_by_key(|(index, expected)| {
            let all = EditCounts::compare(expected, &actual);
            (
                references[*index] != folded,
                all.missed + all.extra,
                usize::MAX - all.matched,
            )
        })
        .unwrap();

    counts.errors = 1;
    let (wanted_words, wanted_punctuation) = split_words(&input_tokens, &expected);
    let (made_words, made_punctuation) = split_words(&input_tokens, &actual);
    counts.words = EditCounts::compare(&wanted_words, &made_words);
    counts.punctuation = EditCounts::compare(&wanted_punctuation, &made_punctuation);
    counts.extra_elsewhere = actual
        .difference(&expected)
        .filter(|(start, end, _)| {
            !expected
                .iter()
                .any(|(from, to, _)| start <= to && from <= end)
        })
        .count();
    counts.case = EditCounts::compare(
        &case_edits(&item.input, &item.accept[best]),
        &case_edits(&item.input, output),
    );

    let matched = counts.words.matched + counts.punctuation.matched;
    let extra = counts.words.extra + counts.punctuation.extra;
    if references[best] == folded {
        counts.exact = 1;
    } else if folded == input {
        counts.missed = 1;
    } else if matched > 0 && extra == 0 && matched < expected.len() {
        counts.partial = 1;
    } else {
        // Includes an output that differs from a reference only in spacing.
        counts.wrong = 1;
    }
    counts
}

#[derive(Default)]
pub struct CorpusReport {
    groups: BTreeMap<String, CorpusCounts>,
}

impl CorpusReport {
    pub fn record(&mut self, row: &CorpusItem, output: &str, rejected: bool) {
        let counts = score_corpus_item(&row.item, output, rejected);
        let mut keys = vec![
            "all".to_owned(),
            format!("source {}", row.source),
            format!("source {} / {}", row.source, row.item.category),
            format!("category {}", row.item.category),
        ];
        keys.extend(row.tags.iter().map(|tag| format!("tag {tag}")));
        for key in keys {
            *self.groups.entry(key).or_default() += counts;
        }
    }

    pub fn group(&self, key: &str) -> CorpusCounts {
        self.groups.get(key).copied().unwrap_or_default()
    }

    /// Prints totals only, so a sealed corpus stays out of logs.
    pub fn print_summary(&self, label: &str) {
        println!("{label}");
        for (key, c) in &self.groups {
            if c.errors > 0 {
                println!(
                    "  {key}: errors {}: {} exact, {} partial, {} missed, {} wrong; word edits {} matched, {} missed, {} extra; punctuation edits {} / {} / {}; {} extra edits away from any marked error; case-only edits {} / {} / {}",
                    c.errors,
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
                    c.extra_elsewhere,
                    c.case.matched,
                    c.case.missed,
                    c.case.extra,
                );
            }
            if c.controls > 0 {
                println!(
                    "  {key}: controls {}: {} changed ({} edits); case only {} ({} case edits in all controls)",
                    c.controls,
                    c.controls_changed,
                    c.control_edits,
                    c.controls_case_only,
                    c.control_case_edits,
                );
            }
        }
        println!("  rejected: {}", self.group("all").rejected);
    }
}
