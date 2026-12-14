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
    Edit, EverydayItem, EverydayKind, matching_runs, parse_everyday, tokens,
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

/// Whether `old` and `new` hold the same letters with other word breaks, such
/// as `alot` and `a lot`, or `un-ruly` and `unruly`.
fn only_moves_breaks(old: &[&str], new: &[&str]) -> bool {
    let letters = |tokens: &[&str]| {
        tokens
            .iter()
            .filter(|token| **token != "-")
            .copied()
            .collect::<String>()
    };
    let old_letters = letters(old);
    old.len() != new.len() && !old_letters.is_empty() && old_letters == letters(new)
}

/// One step of the alignment inside a changed span.
#[derive(Clone, Copy)]
enum Step {
    Pair,
    Delete,
    Insert,
    /// A split or joined word: this many old and new tokens form one edit.
    Break(usize, usize),
}

/// Like `edits`, but splits a span that holds more than one mistake. Otherwise
/// a word fixed beside a missing word, a full stop, or a split or joined word
/// would form one edit, and fixing only one of them would count as wrong.
fn fine_edits<'a>(input: &[&str], output: &[&'a str]) -> HashSet<Edit<'a>> {
    let mut runs = Vec::new();
    matching_runs(input, output, 0, 0, &mut runs);
    runs.push((input.len(), output.len(), 0));
    let mut fine = HashSet::new();
    let (mut from_a, mut from_b) = (0, 0);
    for (a, b, length) in runs {
        split_span(from_a, &input[from_a..a], &output[from_b..b], &mut fine);
        (from_a, from_b) = (a + length, b + length);
    }
    fine
}

/// Adds the edits that turn `old`, which starts at token `start`, into `new`.
fn split_span<'a>(start: usize, old: &[&str], new: &[&'a str], fine: &mut HashSet<Edit<'a>>) {
    if old.is_empty() || new.is_empty() {
        if !(old.is_empty() && new.is_empty()) {
            fine.insert((start, start + old.len(), new.to_vec()));
        }
        return;
    }
    // Cheapest pairing of old and new tokens. A word never pairs with
    // punctuation, and a pair with a longer shared start is cheaper. A split or
    // joined word is cheaper than pairing its parts, and two of them cost less than one
    // that covers both, so neighbours stay apart.
    let pair = |a: &str, b: &str| {
        let shared = a.chars().zip(b.chars()).take_while(|(x, y)| x == y);
        if is_word(a) == is_word(b) {
            19 - shared.count().min(9)
        } else {
            100
        }
    };
    let (rows, columns) = (old.len(), new.len());
    let mut best = vec![vec![(0, Step::Pair); columns + 1]; rows + 1];
    for a in (0..=rows).rev() {
        for b in (0..=columns).rev() {
            let mut options = Vec::new();
            for to_a in a + 1..=rows {
                for to_b in b + 1..=columns {
                    if only_moves_breaks(&old[a..to_a], &new[b..to_b]) {
                        let (down, right) = (to_a - a, to_b - b);
                        let cost = 3 * (down + right) - 4;
                        options.push((cost + best[to_a][to_b].0, Step::Break(down, right)));
                    }
                }
            }
            if a < rows && b < columns {
                options.push((pair(old[a], new[b]) + best[a + 1][b + 1].0, Step::Pair));
            }
            if a < rows {
                options.push((10 + best[a + 1][b].0, Step::Delete));
            }
            if b < columns {
                options.push((10 + best[a][b + 1].0, Step::Insert));
            }
            // Ties go to the first option, so equal spans always split alike.
            if let Some(step) = options.into_iter().min_by_key(|(cost, _)| *cost) {
                best[a][b] = step;
            }
        }
    }
    let (mut a, mut b) = (0, 0);
    let mut steps = Vec::new();
    while a < rows || b < columns {
        let step = best[a][b].1;
        steps.push((a, b, step));
        let (down, right) = match step {
            Step::Pair => (1, 1),
            Step::Delete => (1, 0),
            Step::Insert => (0, 1),
            Step::Break(down, right) => (down, right),
        };
        (a, b) = (a + down, b + right);
    }
    if rows == columns
        && !steps
            .iter()
            .any(|(.., step)| matches!(step, Step::Break(..)))
    {
        // Adjacent one-for-one substitutions, paired in order as in `edits`.
        fine.extend((0..rows).map(|at| (start + at, start + at + 1, vec![new[at]])));
        return;
    }
    let mut steps = steps.into_iter().peekable();
    while let Some((a, b, step)) = steps.next() {
        let at = start + a;
        match step {
            Step::Pair if old[a] == new[b] => {}
            Step::Pair => {
                fine.insert((at, at + 1, vec![new[b]]));
            }
            Step::Delete => {
                fine.insert((at, at + 1, Vec::new()));
            }
            Step::Break(down, right) => {
                fine.insert((at, at + down, new[b..b + right].to_vec()));
            }
            Step::Insert => {
                // Words inserted at one place stay together.
                let mut end = b + 1;
                while steps
                    .next_if(|(_, next, step)| {
                        matches!(step, Step::Insert) && is_word(new[*next]) == is_word(new[b])
                    })
                    .is_some()
                {
                    end += 1;
                }
                fine.insert((at, at, new[b..end].to_vec()));
            }
        }
    }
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

/// The closest reference and its edits: an exact match first, then the fewest differences.
fn closest<'a>(
    input: &[&str],
    folded: &str,
    references: &'a [String],
    actual: &HashSet<Edit<'_>>,
) -> (usize, HashSet<Edit<'a>>) {
    references
        .iter()
        .map(|reference| fine_edits(input, &tokens(reference)))
        .enumerate()
        .min_by_key(|(index, expected)| {
            let all = EditCounts::compare(expected, actual);
            (
                references[*index] != folded,
                all.missed + all.extra,
                usize::MAX - all.matched,
            )
        })
        .unwrap()
}

/// Word edits that the closest reference wants and `output` lacks, as old and new words.
/// For counting only: they hold text from the corpus.
#[allow(dead_code)]
pub fn missed_edits(item: &EverydayItem, output: &str) -> Vec<(Vec<String>, Vec<String>)> {
    let (input, folded) = (fold(&item.input), fold(output));
    let input_tokens = tokens(&input);
    let actual = fine_edits(&input_tokens, &tokens(&folded));
    let references: Vec<_> = item.accept.iter().map(|text| fold(text)).collect();
    let (_, expected) = closest(&input_tokens, &folded, &references, &actual);
    let owned = |tokens: &[&str]| tokens.iter().map(|token| (*token).to_owned()).collect();
    split_words(&input_tokens, &expected)
        .0
        .difference(&actual)
        .map(|(start, end, new)| (owned(&input_tokens[*start..*end]), owned(new)))
        .collect()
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

    let references: Vec<_> = item.accept.iter().map(|text| fold(text)).collect();
    let (best, expected) = closest(&input_tokens, &folded, &references, &actual);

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
