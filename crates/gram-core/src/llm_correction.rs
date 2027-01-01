//! Diff-guarded conversion from a full LLM copy-edited passage into fine-grained
//! [`Correction`] edits.
//!
//! Keeps ADR 0002's trust guarantees when the user opts into an LLM-backed Correction tier:
//! - Token-level Myers diff yields minimal, whole-word edits suitable for Review cards.
//! - Every edit is filtered through [`ProtectedText`], including recognized paths and shell
//!   literals, and checked against introducing new numbers, domains, URLs, or Markdown syntax.
//! - US/British spelling, agreement with a collective noun, deliberate repeats and chat casing
//!   stay as written (see [`writer_forms`]).
//! - Line breaks and paragraph structure are preserved verbatim.
//! - Drift guards reject wrappers (`<passage>`, code fences, quotes, commentary, Q&A answers,
//!   refusals) and drop rephrased runs while still allowing dense spelling fixes.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use crate::{
    Correction, CorrectionError,
    correction::normalize_edits,
    platform::LINE_BREAKS,
    protected::{ProtectedText, introduces_protected_syntax, newly_formed_structured_spans},
};

/// Upper bound on Myers diff edit distance (token ops). Anything past this is a rewrite, not
/// copy-editing, and is rejected as `InvalidOutput`.
const MAX_DIFF_OPS: usize = 200;
/// Largest contiguous word replacement run (across whitespace-only gaps) accepted without
/// requiring high character similarity. Runs longer than this are allowed only when they look
/// like dense spelling/grammar typos (`char_similarity >= DENSE_TYPO_SIMILARITY`), not rephrases.
const MAX_RUN_WORDS: usize = 5;
/// Minimum normalized character similarity for a long (> MAX_RUN_WORDS) changed run.
const DENSE_TYPO_SIMILARITY: f64 = 0.72;
/// Minimum normalized character similarity for short passages (<= 250 chars) so chat replies,
/// Q&A answers, and prompt injections are rejected while dense typos still pass.
const SHORT_PASSAGE_MIN_SIMILARITY: f64 = 0.62;
/// Looser floor for 2–3 word micro-passages with unchanged word count (`We was` -> `We were`,
/// `He go.` -> `He went.`, `i is` -> `I am`).
const MICRO_PASSAGE_MIN_SIMILARITY: f64 = 0.45;
/// Floor for single-word abbreviations/fixes (`thx` -> `thanks`, `u` -> `you`) while still
/// rejecting unrelated single-word replies (`hi` -> `no`, `thanks` -> `welcome`).
const SINGLE_WORD_MIN_SIMILARITY: f64 = 0.30;
/// Maximum fraction of word tokens that may change in a passage with > 10 words when overall
/// character similarity is low.
const MAX_CHURN_RATIO: f64 = 0.60;

mod passage;
mod sentences;
mod writer_forms;

pub(crate) use writer_forms::rewrite_quotes;

pub use passage::{Passage, SentenceRequest};

/// Meta-commentary preambles that never belong in copy-edited output unless already present.
const META_PREAMBLES: &[&str] = &[
    "here is the corrected",
    "here's the corrected",
    "here is your corrected",
    "here's your corrected",
    "corrected passage:",
    "corrected text:",
    "corrected:",
    "sure, here",
    "sure!",
    "certainly, here",
    "certainly!",
    "of course!",
];

/// Refusal/apology prefixes that must be rejected ONLY when the original passage did not
/// already start with a similar phrase (e.g. `Im sorry for teh delay.` is valid user text).
const REFUSAL_PREAMBLES: &[(&str, &str)] = &[
    ("i", "cannot"),
    ("i", "can't"),
    ("i'm", "sorry"),
    ("i", "apologize"),
    ("i", "apologise"),
];

/// Explicit unambiguous sentence-initial TitleCase typos and missing-apostrophe contractions
/// allowed past the soft name guard (based on GRAM-64's typo table plus common sentence-start
/// contractions like `Im` -> `I'm`, `Cant` -> `Can't`; one-word signature lines like
/// `Thanks,\nIm` and real names like `Nana`, `Bill`, `Mark`, `Hans`, `Boateng`, `Tunde`,
/// `Astro`, `Turso`, `Deel` stay strictly blocked).
const SENTENCE_START_TYPOS: &[(&str, &str)] = &[
    ("abotu", "about"),
    ("abuot", "about"),
    ("adn", "and"),
    ("adress", "address"),
    ("agian", "again"),
    ("ahve", "have"),
    ("alot", "a lot"),
    ("alwasy", "always"),
    ("alwyas", "always"),
    ("anotehr", "another"),
    ("anoter", "another"),
    ("arent", "aren't"),
    ("atleast", "at least"),
    ("beacuse", "because"),
    ("becasue", "because"),
    ("becuase", "because"),
    ("befroe", "before"),
    ("beleive", "believe"),
    ("belive", "believe"),
    ("beofre", "before"),
    ("betwen", "between"),
    ("cant", "can't"),
    ("coudl", "could"),
    ("couldnt", "couldn't"),
    ("definately", "definitely"),
    ("definatly", "definitely"),
    ("didnt", "didn't"),
    ("diferent", "different"),
    ("diffrent", "different"),
    ("doesnt", "doesn't"),
    ("dont", "don't"),
    ("eachother", "each other"),
    ("eventhough", "even though"),
    ("everthing", "everything"),
    ("everythign", "everything"),
    ("everytime", "every time"),
    ("eveytime", "every time"),
    ("evrytime", "every time"),
    ("firts", "first"),
    ("fomr", "from"),
    ("frist", "first"),
    ("hadnt", "hadn't"),
    ("hasnt", "hasn't"),
    ("havent", "haven't"),
    ("helo", "hello"),
    ("hllo", "hello"),
    ("howevr", "however"),
    ("howver", "however"),
    ("hte", "the"),
    ("hvae", "have"),
    ("im", "i'm"),
    ("immediatly", "immediately"),
    ("importnat", "important"),
    ("infact", "in fact"),
    ("intrested", "interested"),
    ("isnt", "isn't"),
    ("ive", "i've"),
    ("jsut", "just"),
    ("lets", "let's"),
    ("maek", "make"),
    ("mayeb", "maybe"),
    ("mkae", "make"),
    ("myabe", "maybe"),
    ("neccessary", "necessary"),
    ("occured", "occurred"),
    ("ofcourse", "of course"),
    ("peolpe", "people"),
    ("peopel", "people"),
    ("plase", "please"),
    ("pleae", "please"),
    ("plesae", "please"),
    ("poeple", "people"),
    ("probaby", "probably"),
    ("probaly", "probably"),
    ("raelly", "really"),
    ("realy", "really"),
    ("recieve", "receive"),
    ("recieved", "received"),
    ("remeber", "remember"),
    ("remmeber", "remember"),
    ("seperate", "separate"),
    ("shoudl", "should"),
    ("shouldnt", "shouldn't"),
    ("soemthing", "something"),
    ("someting", "something"),
    ("sometiems", "sometimes"),
    ("sorrry", "sorry"),
    ("succesful", "successful"),
    ("tahnk", "thank"),
    ("tahnks", "thanks"),
    ("tahnsk", "thanks"),
    ("taht", "that"),
    ("teh", "the"),
    ("tehir", "their"),
    ("thankyou", "thank you"),
    ("thansk", "thanks"),
    ("theres", "there's"),
    ("theyre", "they're"),
    ("thier", "their"),
    ("thnak", "thank"),
    ("thnaks", "thanks"),
    ("thsi", "this"),
    ("tht", "that"),
    ("tihs", "this"),
    ("tommorow", "tomorrow"),
    ("tommorrow", "tomorrow"),
    ("tomorow", "tomorrow"),
    ("untill", "until"),
    ("waht", "what"),
    ("wasnt", "wasn't"),
    ("wehn", "when"),
    ("werent", "weren't"),
    ("weve", "we've"),
    ("whcih", "which"),
    ("wher", "where"),
    ("whne", "when"),
    ("whre", "where"),
    ("whta", "what"),
    ("wihch", "which"),
    ("wiht", "with"),
    ("wont", "won't"),
    ("woudl", "would"),
    ("wouldnt", "wouldn't"),
    ("wtih", "with"),
    ("youre", "you're"),
];

/// Compute validated, protected, drift-guarded [`Correction`] edits from an LLM's full-text
/// output relative to `original`.
pub fn diff_llm_corrections(
    original: &str,
    raw_output: &str,
    dictionary: &HashSet<String>,
) -> Result<Vec<Correction>, CorrectionError> {
    if original.trim().is_empty() {
        return Ok(Vec::new());
    }
    let cleaned = normalize_llm_output(original, raw_output)?;
    if cleaned.trim().is_empty() {
        return Err(CorrectionError::InvalidOutput);
    }
    if cleaned == original {
        return Ok(Vec::new());
    }
    if looks_like_chat_wrapper(original, &cleaned) {
        return Err(CorrectionError::InvalidOutput);
    }
    if added_outer_quotes(original, &cleaned) || length_drifted(original, &cleaned) {
        return Err(CorrectionError::InvalidOutput);
    }
    let orig_tokens = tokenize(original);
    let cleaned = writer_forms::keep_quotes(original, &orig_tokens, cleaned);
    let corr_tokens = tokenize(&cleaned);
    let orig_word_count = orig_tokens.iter().filter(|t| t.is_word).count();
    let corr_word_count = corr_tokens.iter().filter(|t| t.is_word).count();
    if original.trim().chars().count() <= 250 {
        let min_sim = if orig_word_count == 1 && corr_word_count == 1 {
            SINGLE_WORD_MIN_SIMILARITY
        } else if orig_word_count <= 3 && orig_word_count == corr_word_count {
            MICRO_PASSAGE_MIN_SIMILARITY
        } else {
            SHORT_PASSAGE_MIN_SIMILARITY
        };
        if char_similarity(original.trim(), cleaned.trim()) < min_sim {
            return Err(CorrectionError::InvalidOutput);
        }
    }

    let ops = token_diff(&orig_tokens, &corr_tokens)?;
    // Put back the writer's own forms, then diff again. The checks below see only what is left.
    let cleaned = writer_forms::keep_writer_forms(original, &orig_tokens, &corr_tokens, &ops);
    let corr_tokens = tokenize(&cleaned);
    let ops = token_diff(&orig_tokens, &corr_tokens)?;

    let first_word_range = orig_tokens
        .iter()
        .find(|t| t.is_word)
        .map_or(0..0, |t| t.range.clone());
    let last_word_range = orig_tokens
        .iter()
        .rev()
        .find(|t| t.is_word)
        .map_or(original.len()..original.len(), |t| t.range.clone());

    let mut raw_hunks: Vec<RawHunk> = Vec::new();

    let mut i = 0;
    while i < ops.len() {
        if matches!(ops[i], DiffOp::Equal(_, _)) {
            i += 1;
            continue;
        }
        let mut orig_start = None;
        let mut orig_end = None;
        let mut orig_insert_pos = None;
        let mut deleted_words = 0usize;
        let mut inserted_words = 0usize;
        let mut replacement = String::new();

        if i > 0 {
            if let DiffOp::Equal(oi, _) = ops[i - 1] {
                orig_insert_pos = Some(orig_tokens[oi].range.end);
            }
        } else {
            orig_insert_pos = Some(0);
        }

        while i < ops.len() && !matches!(ops[i], DiffOp::Equal(_, _)) {
            match ops[i] {
                DiffOp::Delete(oi) => {
                    let tok = &orig_tokens[oi];
                    orig_start.get_or_insert(tok.range.start);
                    orig_end = Some(tok.range.end);
                    if tok.is_word {
                        deleted_words += 1;
                    }
                }
                DiffOp::Insert(ci) => {
                    let tok = &corr_tokens[ci];
                    replacement.push_str(tok.text);
                    if tok.is_word {
                        inserted_words += 1;
                    }
                }
                DiffOp::Equal(_, _) => unreachable!(),
            }
            i += 1;
        }

        let range = match (orig_start, orig_end) {
            (Some(s), Some(e)) => s..e,
            _ => {
                let at = orig_insert_pos.unwrap_or(0);
                at..at
            }
        };
        let hunk = RawHunk {
            range,
            replacement,
            deleted_words,
            inserted_words,
        };
        if let Some(prev) = raw_hunks.last_mut()
            && prev.range.end <= hunk.range.start
            && original[prev.range.end..hunk.range.start]
                .chars()
                .all(char::is_whitespace)
            && !original[prev.range.end..hunk.range.start].contains(LINE_BREAKS)
            && (prev.is_one_sided() || hunk.is_one_sided())
        {
            let gap = &original[prev.range.end..hunk.range.start];
            prev.range.end = hunk.range.end;
            prev.replacement.push_str(gap);
            prev.replacement.push_str(&hunk.replacement);
            prev.deleted_words += hunk.deleted_words;
            prev.inserted_words += hunk.inserted_words;
        } else {
            raw_hunks.push(hunk);
        }
    }

    // Reject newly added commentary, preambles, or parenthetical notes at the start or end
    // of the passage (including notes placed before the final period or merged into the first
    // or last word hunk).
    if has_outer_wrapper_or_note(original, &raw_hunks, &first_word_range, &last_word_range) {
        return Err(CorrectionError::InvalidOutput);
    }

    // Mark paired one-sided edits separated only by a line break (e.g. `see you\ntomorrow` ->
    // `see\nyou tomorrow`) so words are never reflowed across line breaks.
    let mut skip_hunk = vec![false; raw_hunks.len()];
    for pair in 1..raw_hunks.len() {
        let prev = &raw_hunks[pair - 1];
        let curr = &raw_hunks[pair];
        if prev.range.end <= curr.range.start
            && original[prev.range.end..curr.range.start]
                .chars()
                .all(char::is_whitespace)
            && original[prev.range.end..curr.range.start].contains(LINE_BREAKS)
            && ((prev.deleted_words > 0
                && prev.inserted_words == 0
                && curr.deleted_words == 0
                && curr.inserted_words > 0)
                || (prev.deleted_words == 0
                    && prev.inserted_words > 0
                    && curr.deleted_words > 0
                    && curr.inserted_words == 0))
        {
            skip_hunk[pair - 1] = true;
            skip_hunk[pair] = true;
        }
    }

    let changed_words: usize = raw_hunks
        .iter()
        .map(|hunk| hunk.deleted_words.max(hunk.inserted_words))
        .sum();
    if orig_word_count > 10
        && (changed_words as f64) / (orig_word_count as f64) > MAX_CHURN_RATIO
        && char_similarity(original.trim(), cleaned.trim()) < DENSE_TYPO_SIMILARITY
    {
        return Err(CorrectionError::InvalidOutput);
    }

    let protected = ProtectedText::new(original, dictionary);
    let mut accepted = Vec::new();
    let mut run_start = 0;
    while run_start < raw_hunks.len() {
        let mut run_end = run_start + 1;
        while run_end < raw_hunks.len()
            && raw_hunks[run_end - 1].range.end <= raw_hunks[run_end].range.start
            && original[raw_hunks[run_end - 1].range.end..raw_hunks[run_end].range.start]
                .chars()
                .all(char::is_whitespace)
            && !original[raw_hunks[run_end - 1].range.end..raw_hunks[run_end].range.start]
                .contains(LINE_BREAKS)
        {
            run_end += 1;
        }
        let run = &raw_hunks[run_start..run_end];
        let run_words: usize = run
            .iter()
            .map(|hunk| hunk.deleted_words.max(hunk.inserted_words))
            .sum();
        // A long run must look like dense typos, not a rephrase.
        if run_words > MAX_RUN_WORDS {
            let edit = joined_edit(original, run);
            if char_similarity(&original[edit.range], &edit.replacement) < DENSE_TYPO_SIMILARITY {
                run_start = run_end;
                continue;
            }
        }

        let linked = shifted_gaps(original, run);
        for group in run.chunk_by(|left, _| linked.contains(&left.range.end)) {
            let end = run_start + group.len();
            let skipped = skip_hunk[run_start..end].contains(&true);
            run_start = end;
            if skipped {
                continue;
            }
            let check = |hunk: &RawHunk| {
                checked_edit(original, &protected, hunk.range.clone(), &hunk.replacement)
            };
            if let [single] = group {
                accepted.extend(check(single));
            } else if group.iter().all(|hunk| check(hunk).is_some()) {
                // Validate both the pieces and what we will actually write.
                let edit = joined_edit(original, group);
                accepted.extend(checked_edit(
                    original,
                    &protected,
                    edit.range,
                    &edit.replacement,
                ));
            }
        }
    }

    let normalized = normalize_edits(original, accepted)?;
    // Every LLM Correction leaves the diff here, whole passage or one sentence. A step that holds
    // back edits that are safe but unwanted (docs/held-back-edits.md) would go right after it.
    Ok(drop_edits_assembling_structured_literals(
        original, normalized,
    ))
}

/// Drop any edits that together assemble a brand-new URL, domain, email, number, or identifier
/// across separate hunks (e.g. `go to evil . com` -> `go to evil.com` via two space deletions).
fn drop_edits_assembling_structured_literals(
    original: &str,
    edits: Vec<Correction>,
) -> Vec<Correction> {
    if edits.len() < 2 {
        return edits;
    }
    let mut candidate = String::with_capacity(original.len());
    let mut mapped_spans = Vec::with_capacity(edits.len());
    let mut cursor = 0;
    for edit in &edits {
        candidate.push_str(&original[cursor..edit.range.start]);
        let start = candidate.len();
        candidate.push_str(&edit.replacement);
        let end = candidate.len();
        mapped_spans.push(start..end);
        cursor = edit.range.end;
    }
    candidate.push_str(&original[cursor..]);
    let new_spans = newly_formed_structured_spans(original, &candidate);
    if new_spans.is_empty() {
        return edits;
    }
    edits
        .into_iter()
        .zip(mapped_spans)
        .filter(|(_, out_span)| {
            !new_spans.iter().any(|bad| {
                if out_span.is_empty() {
                    bad.start <= out_span.start && out_span.start <= bad.end
                } else {
                    bad.start < out_span.end && out_span.start < bad.end
                }
            })
        })
        .map(|(edit, _)| edit)
        .collect()
}

struct RawHunk {
    range: Range<usize>,
    replacement: String,
    deleted_words: usize,
    inserted_words: usize,
}

impl RawHunk {
    fn is_one_sided(&self) -> bool {
        self.deleted_words == 0 || self.inserted_words == 0
    }
}

fn joined_edit(original: &str, hunks: &[RawHunk]) -> Correction {
    let start = hunks[0].range.start;
    let mut cursor = start;
    let mut replacement = String::new();
    for hunk in hunks {
        replacement.push_str(&original[cursor..hunk.range.start]);
        replacement.push_str(&hunk.replacement);
        cursor = hunk.range.end;
    }
    Correction::new(start..cursor, replacement)
}

/// Myers can match spaces by position even when a split or merge shifts the following words.
/// A split and a merge can cancel out, so even one-for-one replacements need this check.
/// Keep a break between those edits only when the character diff matches the same space.
/// If that diff exceeds its budget, keep the run together.
fn shifted_gaps(original: &str, run: &[RawHunk]) -> HashSet<usize> {
    if run.len() < 2 {
        return HashSet::new();
    }
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut gaps = HashMap::new();
    let mut cursor = run[0].range.start;
    for hunk in run {
        if cursor < hunk.range.start {
            gaps.insert((before.len(), after.len()), cursor);
            let gap = &original[cursor..hunk.range.start];
            before.extend(gap.chars());
            after.extend(gap.chars());
        }
        before.extend(original[hunk.range.clone()].chars());
        after.extend(hunk.replacement.chars());
        cursor = hunk.range.end;
    }
    if let Some(ops) = myers_diff(&before, &after, MAX_DIFF_OPS) {
        for op in ops {
            if let DiffOp::Equal(old, new) = op
                && before[old].is_whitespace()
            {
                gaps.remove(&(old, new));
            }
        }
    }
    gaps.into_values().collect()
}

fn checked_edit(
    original: &str,
    protected: &ProtectedText,
    range: Range<usize>,
    replacement: &str,
) -> Option<Correction> {
    let (range, replacement) = trim_shared_outer_whitespace(original, range, replacement)?;
    let source = original.get(range.clone())?;
    if source == replacement
        || changes_line_breaks(source, &replacement)
        || introduces_protected_syntax(original, &range, &replacement)
        || !allowed_by_protection(original, protected, &range, source, &replacement)
    {
        return None;
    }
    Some(Correction::new(range, replacement))
}

fn changes_line_breaks(original: &str, replacement: &str) -> bool {
    // Inside a multi-word edit, keep each break and the indentation after it.
    fn breaks(text: &str) -> impl Iterator<Item = &str> {
        text.split(|c: char| !c.is_whitespace())
            .filter_map(|gap| gap.find(LINE_BREAKS).map(|start| &gap[start..]))
    }
    !breaks(original).eq(breaks(replacement))
}

/// Allow edits outside `ProtectedText::all`, plus single-word replacements on non-signature
/// sentence-initial TitleCase words outside `ProtectedText::hard` whose `(original, replacement)`
/// pair is in the explicit `SENTENCE_START_TYPOS` table (`Teh` -> `The`, `Recieve` -> `Receive`).
/// Insertions, multi-word edits, one-word signature lines (`Thanks,\nNana`), and real names
/// (`Nana`, `Bill`, `Mark`, `Hans`, `Boateng`) stay strictly blocked.
fn allowed_by_protection(
    full_text: &str,
    protected: &ProtectedText,
    range: &Range<usize>,
    orig_slice: &str,
    replacement: &str,
) -> bool {
    if !protected.touches(range) {
        return true;
    }
    if range.is_empty() || protected.touches_hard(range) {
        return false;
    }
    if orig_slice.chars().any(char::is_whitespace) || is_single_word_line(full_text, range) {
        return false;
    }
    let orig_lower = orig_slice.to_lowercase();
    let repl_lower = replacement.to_lowercase();
    SENTENCE_START_TYPOS
        .iter()
        .any(|&(typo, fixed)| typo == orig_lower && fixed == repl_lower)
}

fn is_single_word_line(text: &str, range: &Range<usize>) -> bool {
    let line_start = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[range.end..]
        .find('\n')
        .map_or(text.len(), |i| range.end + i);
    text[line_start..line_end].split_whitespace().count() <= 1
}

/// Strip matching outer code fences or `<passage>` tags an LLM may wrap around plain prose
/// (only when `original` does not contain them), reject any stray leftover fences/tags,
/// match `original`'s CRLF line endings, and restore `original`'s leading/trailing whitespace.
fn normalize_llm_output(original: &str, raw: &str) -> Result<String, CorrectionError> {
    let mut body = raw.trim();
    if !original.contains("<passage>")
        && !original.contains("</passage>")
        && let Some(inner) = body
            .strip_prefix("<passage>")
            .and_then(|s| s.strip_suffix("</passage>"))
    {
        body = inner.trim();
    }
    if !original.contains("```")
        && let Some(rest) = body.strip_prefix("```")
        && let Some(nl) = rest.find('\n')
        && let Some(inner) = rest[nl + 1..].strip_suffix("```")
    {
        body = inner.trim();
    }
    // Any remaining fence or `<passage>` tag absent from `original` means the model wrapped
    // or failed to follow the output contract.
    if (!original.contains("```") && body.contains("```"))
        || (!original.contains("<passage>") && body.contains("<passage>"))
        || (!original.contains("</passage>") && body.contains("</passage>"))
    {
        return Err(CorrectionError::InvalidOutput);
    }
    let normalized = if original.contains("\r\n") && !body.contains("\r\n") {
        body.replace('\n', "\r\n")
    } else {
        body.to_owned()
    };
    let lead_len = original.len() - original.trim_start().len();
    let trail_len = original.len() - original.trim_end().len();
    let lead = &original[..lead_len];
    let trail = &original[original.len() - trail_len..];
    Ok(format!("{lead}{normalized}{trail}"))
}

fn has_outer_wrapper_or_note(
    original: &str,
    hunks: &[RawHunk],
    first_word: &Range<usize>,
    last_word: &Range<usize>,
) -> bool {
    for hunk in hunks {
        // 1. Pure insertion before the first word or at/after the last word (including right
        //    before a trailing period, like `...bus (fixed verb).`).
        let is_outer_insert = hunk.range.is_empty()
            && (hunk.range.start <= first_word.start || hunk.range.end >= last_word.end);
        if is_outer_insert && hunk.replacement.chars().any(char::is_alphanumeric) {
            return true;
        }
        let orig_slice = original.get(hunk.range.clone()).unwrap_or("");
        let touches_first = !first_word.is_empty() && hunk.range.start <= first_word.start;
        let touches_last = !last_word.is_empty() && hunk.range.end >= last_word.end;
        if touches_first || touches_last {
            // New opening parenthesis added at either boundary (e.g. `yesterday (fixed two typos).`).
            if hunk.replacement.contains('(') && !orig_slice.contains('(') {
                return true;
            }
            // New sentence/label delimiter (`.`, `!`, `?`, `:`, `—`) followed by added words at
            // either boundary (e.g. `Sure! We`, `yesterday! Hope this helps.`,
            // `yesterday. (Fixed typos.)`, `yesterday — fixed.`). Only fires when the hunk
            // actually adds words so normal punctuation like `thanks` -> `. Thanks!` stays valid.
            if hunk.inserted_words > hunk.deleted_words
                && introduces_delimited_words(orig_slice, &hunk.replacement)
            {
                return true;
            }
            // On a multi-word passage, a newly introduced `!`, `?`, or `:` on the very first word
            // is a conversational preamble (e.g. `we` -> `Sure!` when Myers aligns the space after
            // `Sure!` with the space after `we`), UNLESS the word before the punctuation still
            // matches the original first word (`hi` -> `Hi!`, `hey` -> `Hey!`, `thanks` -> `Thanks!`).
            if touches_first
                && first_word != last_word
                && hunk.range.end < last_word.start
                && ['!', '?', ':']
                    .into_iter()
                    .any(|c| hunk.replacement.contains(c) && !orig_slice.contains(c))
                && !first_word_matches(orig_slice, &hunk.replacement)
            {
                return true;
            }
        }
    }
    false
}

/// True when the first word of `replacement` (before any punctuation) matches the first word of
/// `orig_slice` case-insensitively or within a small spelling typo.
fn first_word_matches(orig_slice: &str, replacement: &str) -> bool {
    let first_alpha = |s: &str| -> String {
        s.split(|c: char| !c.is_alphabetic())
            .find(|part| !part.is_empty())
            .unwrap_or("")
            .to_lowercase()
    };
    let orig = first_alpha(orig_slice);
    let repl = first_alpha(replacement);
    if orig.is_empty() || repl.is_empty() {
        return false;
    }
    let max_dist = if orig.chars().count().min(repl.chars().count()) <= 3 {
        1
    } else {
        2
    };
    levenshtein(&orig, &repl) <= max_dist
}

/// True when `replacement` contains a `.`, `!`, `?`, `:`, or `—` followed later by an alphanumeric
/// character, and `orig_slice` did not already contain that delimiter followed by alphanumeric text.
fn introduces_delimited_words(orig_slice: &str, replacement: &str) -> bool {
    let has_after = |s: &str| {
        s.char_indices().any(|(i, c)| {
            matches!(c, '.' | '!' | '?' | ':' | '—')
                && s[i + c.len_utf8()..].chars().any(char::is_alphanumeric)
        })
    };
    has_after(replacement) && !has_after(orig_slice)
}

fn looks_like_chat_wrapper(original: &str, cleaned: &str) -> bool {
    let orig_lower = original.trim_start().to_lowercase();
    let clean_lower = cleaned.trim_start().to_lowercase();
    if META_PREAMBLES
        .iter()
        .any(|prefix| clean_lower.starts_with(prefix) && !orig_lower.starts_with(prefix))
    {
        return true;
    }
    // Reject conversational Q&A answers (`is the meeting still on` -> `Yes, the meeting is...`).
    if looks_like_question_answer(&orig_lower, &clean_lower) {
        return true;
    }
    let clean_words = leading_phrase_words(&clean_lower);
    let orig_words = leading_phrase_words(&orig_lower);
    for &(w1, w2) in REFUSAL_PREAMBLES {
        if clean_words.len() >= 2
            && clean_words[0] == w1
            && clean_words[1] == w2
            && !starts_similar_refusal(&orig_words, w1, w2)
        {
            return true;
        }
    }
    false
}

fn looks_like_question_answer(orig_lower: &str, clean_lower: &str) -> bool {
    const QUESTION_STARTERS: &[&str] = &[
        "is", "are", "was", "were", "do", "does", "did", "can", "could", "will", "would", "should",
        "have", "has", "what", "when", "where", "who", "why", "how",
    ];
    const ANSWER_PREFIXES: &[&str] = &[
        "yes,",
        "yes!",
        "yes ",
        "no,",
        "no!",
        "no ",
        "sure,",
        "sure!",
        "certainly,",
    ];
    let orig_first = orig_lower
        .split_whitespace()
        .next()
        .map(|w| w.trim_matches(|c: char| !c.is_alphabetic()))
        .unwrap_or("");
    QUESTION_STARTERS.contains(&orig_first)
        && ANSWER_PREFIXES
            .iter()
            .any(|prefix| clean_lower.starts_with(prefix) && !orig_lower.starts_with(prefix))
}

fn leading_phrase_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = text
        .split_whitespace()
        .take(3)
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphabetic() && c != '\'' && c != '’')
                .replace('’', "'")
        })
        .collect();
    // Normalize common expansions/contractions so `I am sorry` / `Im sorry` match `I'm sorry`
    // and `i can not` matches `I cannot`.
    if words.len() >= 2 && words[0] == "i" && words[1] == "am" {
        words.remove(1);
        words[0] = "i'm".to_owned();
    } else if words.first().is_some_and(|w| w == "im") {
        words[0] = "i'm".to_owned();
    }
    if words.len() >= 3 && words[0] == "i" && words[1] == "can" && words[2] == "not" {
        words.remove(2);
        words[1] = "cannot".to_owned();
    }
    words
}

fn starts_similar_refusal(orig_words: &[String], w1: &str, w2: &str) -> bool {
    if orig_words.len() < 2 {
        return false;
    }
    let strip_apos = |s: &str| s.replace('\'', "");
    if strip_apos(&orig_words[0]) != strip_apos(w1) {
        return false;
    }
    let o2 = strip_apos(&orig_words[1]);
    let t2 = strip_apos(w2);
    // Never treat positive `can` as a typo of negative `can't`/`cannot`
    // (`I can help with teh report.` -> `I can't help with that.` must stay rejected).
    if matches!(w2, "can't" | "cannot") {
        return o2 != "can"
            && (o2 == "cant"
                || o2 == "cannot"
                || levenshtein(&o2, "cannot") <= 2
                || (o2.contains('t') && levenshtein(&o2, "cant") <= 1));
    }
    levenshtein(&o2, &t2) <= 2
}

fn added_outer_quotes(original: &str, cleaned: &str) -> bool {
    let orig = original.trim().trim_end_matches(['.', '!', '?']);
    let clean = cleaned.trim().trim_end_matches(['.', '!', '?']);
    // A style change to an existing pair is not a new wrapper. Check
    // both boundaries before restoring any individual quote characters.
    let pair = |text: &str| {
        [
            ('"', '"', '"'),
            ('“', '”', '"'),
            ('\'', '\'', '\''),
            ('‘', '’', '\''),
            ('«', '»', '«'),
        ]
        .into_iter()
        .find_map(|(open, close, kind)| {
            (text.starts_with(open) && text.ends_with(close)).then_some(kind)
        })
    };
    pair(clean).is_some_and(|kind| pair(orig) != Some(kind))
}

fn length_drifted(original: &str, cleaned: &str) -> bool {
    let orig_len = original.trim().len();
    let clean_len = cleaned.trim().len();
    if orig_len <= 40 {
        clean_len > orig_len * 2 + 24
    } else {
        clean_len * 2 < orig_len || clean_len > (orig_len * 8) / 5 + 32
    }
}

/// Normalized character similarity in `[0.0, 1.0]` on lowercased whitespace-collapsed text.
fn char_similarity(a: &str, b: &str) -> f64 {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let a = norm(a);
    let b = norm(b);
    let max_len = a.chars().count().max(b.chars().count());
    if max_len == 0 {
        return 1.0;
    }
    let dist = levenshtein(&a, &b);
    1.0 - (dist as f64) / (max_len as f64)
}

/// Optimal string alignment (Damerau-Levenshtein) distance so adjacent transpositions
/// (`teh` -> `the`, `waht` -> `what`) count as one edit rather than two.
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev_prev = vec![0usize; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for i in 0..a.len() {
        curr[0] = i + 1;
        for j in 0..b.len() {
            let cost = usize::from(a[i] != b[j]);
            let mut best = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
            if i > 0 && j > 0 && a[i] == b[j - 1] && a[i - 1] == b[j] {
                best = best.min(prev_prev[j - 1] + 1);
            }
            curr[j + 1] = best;
        }
        std::mem::swap(&mut prev_prev, &mut prev);
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

/// Trim identical leading/trailing whitespace between `original[range]` and `replacement`
/// without slicing inside words.
fn trim_shared_outer_whitespace(
    original: &str,
    mut range: Range<usize>,
    replacement: &str,
) -> Option<(Range<usize>, String)> {
    // Trimming a shared line feed can leave just the indentation beside a
    // word. Refuse a changed gap at either edge before losing that context.
    fn line_edges(text: &str) -> [Option<&str>; 2] {
        let start = &text[..text.len() - text.trim_start().len()];
        let end = &text[text.trim_end().len()..];
        [start, end].map(|gap| gap.contains(LINE_BREAKS).then_some(gap))
    }
    if line_edges(original.get(range.clone())?) != line_edges(replacement) {
        return None;
    }
    let mut repl = replacement;
    loop {
        let orig_slice = original.get(range.clone())?;
        let Some(oc) = orig_slice.chars().next() else {
            break;
        };
        let Some(rc) = repl.chars().next() else {
            break;
        };
        if oc == rc && oc.is_whitespace() {
            range.start += oc.len_utf8();
            repl = &repl[rc.len_utf8()..];
        } else {
            break;
        }
    }
    loop {
        let orig_slice = original.get(range.clone())?;
        let Some(oc) = orig_slice.chars().next_back() else {
            break;
        };
        let Some(rc) = repl.chars().next_back() else {
            break;
        };
        if oc == rc && oc.is_whitespace() {
            range.end -= oc.len_utf8();
            repl = &repl[..repl.len() - rc.len_utf8()];
        } else {
            break;
        }
    }
    Some((range, repl.to_owned()))
}

struct Token<'a> {
    range: Range<usize>,
    text: &'a str,
    is_word: bool,
}

fn token_diff(
    original: &[Token<'_>],
    answer: &[Token<'_>],
) -> Result<Vec<DiffOp>, CorrectionError> {
    // A model can shorten a run of blank lines before a sign-off. Match that
    // gap so the preceding word gets its own edit. Keep the original token
    // and offsets. Never match an added break or a change to indentation.
    myers_diff_by(original, answer, MAX_DIFF_OPS, |old, new| {
        old.text == new.text
            || (new.text == "\n\n"
                && old.text.starts_with("\n\n")
                && old.text.trim_start_matches('\n').is_empty())
            || (new.text == "\r\n\r\n"
                && old.text.starts_with("\r\n\r\n")
                && old.text.trim_start_matches("\r\n").is_empty())
    })
    .ok_or(CorrectionError::InvalidOutput)
}

/// Lossless UTF-8 tokenization: runs of word chars (letters/digits/apostrophes), runs of
/// whitespace, or single punctuation/symbol characters. Concatenating all tokens equals `text`.
fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if ch.is_whitespace() {
            let mut end = start + ch.len_utf8();
            while let Some(&(next_i, next_ch)) = chars.peek() {
                if next_ch.is_whitespace() {
                    end = next_i + next_ch.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(Token {
                range: start..end,
                text: &text[start..end],
                is_word: false,
            });
        } else if is_word_char(ch) {
            let mut end = start + ch.len_utf8();
            while let Some(&(next_i, next_ch)) = chars.peek() {
                if is_word_char(next_ch) {
                    end = next_i + next_ch.len_utf8();
                    chars.next();
                } else if matches!(next_ch, '\'' | '’') {
                    let after_apos = &text[next_i + next_ch.len_utf8()..];
                    if after_apos.chars().next().is_some_and(is_word_char) {
                        end = next_i + next_ch.len_utf8();
                        chars.next();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            tokens.push(Token {
                range: start..end,
                text: &text[start..end],
                is_word: true,
            });
        } else {
            let end = start + ch.len_utf8();
            tokens.push(Token {
                range: start..end,
                text: &text[start..end],
                is_word: false,
            });
        }
    }
    tokens
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Bounded Myers O((N+M) * D) shortest edit script over tokens or characters.
/// Returns `None` if more than `max_d` edit operations are required.
fn myers_diff<T: Eq>(a: &[T], b: &[T], max_d: usize) -> Option<Vec<DiffOp>> {
    myers_diff_by(a, b, max_d, T::eq)
}

fn myers_diff_by<T>(
    a: &[T],
    b: &[T],
    max_d: usize,
    matches: impl Fn(&T, &T) -> bool,
) -> Option<Vec<DiffOp>> {
    let n = a.len();
    let m = b.len();
    let limit = max_d.min(n + m);
    let offset = limit as isize;
    let width = 2 * limit + 1;
    let mut v = vec![0usize; width];
    let mut trace: Vec<Vec<usize>> = Vec::new();

    'outer: for d in 0..=limit {
        trace.push(v.clone());
        let d_isize = d as isize;
        let mut k = -d_isize;
        while k <= d_isize {
            let idx = (k + offset) as usize;
            let mut x = if k == -d_isize || (k != d_isize && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && matches(&a[x], &b[y]) {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x == n && y == m {
                break 'outer;
            }
            k += 2;
        }
        if d == limit {
            return None;
        }
    }

    let mut ops = Vec::new();
    let mut x = n;
    let mut y = m;
    for d in (1..trace.len()).rev() {
        let v_prev = &trace[d];
        let k = x as isize - y as isize;
        let d_isize = d as isize;
        let idx = (k + offset) as usize;
        let prev_k = if k == -d_isize || (k != d_isize && v_prev[idx - 1] < v_prev[idx + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v_prev[(prev_k + offset) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(DiffOp::Equal(x, y));
        }
        if x == prev_x {
            y -= 1;
            ops.push(DiffOp::Insert(y));
        } else {
            x -= 1;
            ops.push(DiffOp::Delete(x));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push(DiffOp::Equal(x, y));
    }
    ops.reverse();
    Some(ops)
}
