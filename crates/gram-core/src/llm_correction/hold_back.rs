//! Decides which edits of a local model gram applies on its own.
//!
//! [`diff_llm_corrections`](super::diff_llm_corrections) says which edits are safe to make. A small
//! local model also makes safe edits that nobody asked for: it changes punctuation, and it makes
//! casual words formal. This step holds those back, and the caller can count them or offer them
//! another way. An edit can be held back in part, so that the word fix in it still goes through.
//!
//! The rules need no language. What they must know about English is in [`english`].

use std::{ops::Range, sync::LazyLock};

use regex::Regex;

use super::{
    char_similarity, drop_edits_assembling_structured_literals, trim_shared_outer_whitespace,
};
use crate::{Correction, protected::introduces_protected_syntax};

mod english;

/// A word in any script, or a short form with a dot after every letter, such as `i.e.`.
static WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\p{L}\.)+\p{L}\b\.?|[\p{L}\p{N}][\p{L}\p{M}\p{N}]*(?:['’][\p{L}\p{M}\p{N}]+)*")
        .unwrap()
});

/// A word, a space, a character without width that joins or splits words, or an accent that an
/// edit puts on the word before it.
static NO_MARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{}|[\s\u{{200b}}-\u{{200d}}\p{{M}}]",
        WORD.as_str()
    ))
    .unwrap()
});

/// From here on, a changed word is the same word spelled or inflected another way.
const RESPELLING_SIMILARITY: f64 = 0.6;

/// Below this, two words have nothing to do with each other.
const UNRELATED_SIMILARITY: f64 = 0.5;

/// Marks that never start a sentence, so a capital after one has another cause.
const INSIDE_A_SENTENCE: [char; 7] = [',', '、', '،', '，', '-', '–', '—'];

const COMMAS: [char; 4] = [',', '、', '،', '，'];

const APOSTROPHES: [char; 5] = ['\'', '’', '‘', '`', '´'];

/// Why gram holds an edit back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HoldReason {
    /// Only punctuation changes, or a word that cannot change without the punctuation beside it.
    /// An added or removed apostrophe is a word fix.
    Punctuation,
    /// A casual word the writer chose is made formal, such as `gonna` to `going to`.
    CasualWord,
}

/// The edits to apply, and the ones gram keeps to itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SortedCorrections {
    pub apply: Vec<Correction>,
    pub held_back: Vec<(HoldReason, Correction)>,
}

/// Sorts the edits that [`diff_llm_corrections`](super::diff_llm_corrections) found in `original`.
pub fn hold_back_unwanted(original: &str, mut edits: Vec<Correction>) -> SortedCorrections {
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let clusters = clusters(original, edits);
    let mut pieces: Vec<Piece> = clusters
        .iter()
        .enumerate()
        .flat_map(|(index, (whole, _))| split(original, whole, index))
        .collect();
    hold_punctuation_and_casual_words(original, &mut pieces);
    hold_words_tied_to_punctuation(original, &mut pieces);
    keep_first_letters(original, &mut pieces);
    hold_linked_rewrites(original, &mut pieces);
    validate_added_apostrophes(original, &mut pieces);

    let mut sorted = SortedCorrections::default();
    for (index, (_, edits)) in clusters.into_iter().enumerate() {
        let parts: Vec<_> = pieces
            .iter()
            .filter(|piece| piece.cluster == index)
            .collect();
        for part in &parts {
            if let Some(reason) = part.held {
                let held = Correction::new(part.range.clone(), part.new.as_str());
                sorted.held_back.push((reason, held));
            }
            let left_out = part.left_out.clone();
            sorted
                .held_back
                .extend(left_out.map(|marks| (HoldReason::Punctuation, marks)));
        }
        if parts.iter().any(|part| part.held.is_some() || part.trimmed) {
            sorted.apply.extend(join(original, &parts));
        } else {
            sorted.apply.extend(edits);
        }
    }
    // A part of an edit can spell what the whole edit did not.
    sorted
        .apply
        .retain(|edit| !introduces_protected_syntax(original, &edit.range, &edit.replacement));
    sorted.apply = drop_edits_assembling_structured_literals(original, sorted.apply);
    sorted
}

/// Edits without a word between them, each as one edit and as they were. The diff can split one
/// change at a space (`gonna see` to `going to see`) or at a mark (`ie.` to `i.e.`).
fn clusters(original: &str, edits: Vec<Correction>) -> Vec<(Correction, Vec<Correction>)> {
    let mut clusters: Vec<(Correction, Vec<Correction>)> = Vec::new();
    for edit in edits {
        if let Some((whole, parts)) = clusters.last_mut()
            && let Some(gap) = original.get(whole.range.end..edit.range.start)
            && !gap.contains(|c: char| c.is_alphanumeric() || c == '\n')
        {
            whole.range.end = edit.range.end;
            whole.replacement.push_str(gap);
            whole.replacement.push_str(&edit.replacement);
            parts.push(edit);
        } else {
            clusters.push((edit.clone(), vec![edit]));
        }
    }
    clusters
}

/// A part of an edit that gram applies or holds back as a whole: changed words, or the text
/// between two words, which has no words on either side.
#[derive(Debug)]
struct Piece {
    range: Range<usize>,
    new: String,
    old_words: Vec<String>,
    new_words: Vec<String>,
    /// Which of the [`clusters`] it is a part of.
    cluster: usize,
    held: Option<HoldReason>,
    /// The word was replaced to fit a sentence break that gram will leave out.
    needs_sentence_break: bool,
    /// `new` is no longer what the model wrote: a capital or a mark went back.
    trimmed: bool,
    /// The marks that went back, to count them.
    left_out: Option<Correction>,
}

impl Piece {
    fn old<'a>(&self, original: &'a str) -> &'a str {
        &original[self.range.clone()]
    }

    fn is_word(&self) -> bool {
        !self.old_words.is_empty() || !self.new_words.is_empty()
    }

    /// Words appeared or disappeared, so there is no telling which of the marks inside belong
    /// together.
    fn adds_or_drops_words(&self) -> bool {
        self.old_words.len() != self.new_words.len()
    }

    fn is_one_word_for_another(&self) -> bool {
        self.old_words.len() == 1
            && self.new_words.len() == 1
            && !is_respelling(&self.old_words, &self.new_words)
    }

    /// Not a typo, and not a short form such as `u` for `you`.
    fn is_unrelated_word(&self) -> bool {
        let (old, new) = (self.old_words.concat(), self.new_words.concat());
        char_similarity(&old, &new) < UNRELATED_SIMILARITY && !is_short_for(&old, &new)
    }

    /// The same letters, with or without a capital or an apostrophe.
    fn only_gets_an_apostrophe(&self) -> bool {
        let letters = |words: &[String]| words.concat().replace('\'', "");
        letters(&self.old_words) == letters(&self.new_words)
    }

    fn is_independent_spelling(&self) -> bool {
        if self.only_gets_an_apostrophe() {
            return true;
        }
        let ([old], [new]) = (self.old_words.as_slice(), self.new_words.as_slice()) else {
            return false;
        };
        // A swap of two adjacent letters is a local typing slip. An added or removed letter
        // can instead be part of an inflection that the surrounding rewrite needs.
        let differences: Vec<_> = old
            .chars()
            .zip(new.chars())
            .enumerate()
            .filter(|&(_, (a, b))| a != b)
            .take(3)
            .collect();
        old.chars().count() == new.chars().count()
            && matches!(differences.as_slice(), [(i, (a, b)), (j, (c, d))]
                if *j == i + 1 && a == d && b == c)
    }

    /// Whether a word that disappears here appears in `other`.
    fn has_a_word_moved_to(&self, other: &Piece) -> bool {
        self.old_words.iter().any(|word| {
            !self.new_words.contains(word)
                && other.new_words.contains(word)
                && !other.old_words.contains(word)
        })
    }

    fn changes_marks_between_words(&self, original: &str) -> bool {
        let old = self.old(original);
        if self.old_words.is_empty() || self.new_words.is_empty() {
            return marks(old) != marks(&self.new);
        }
        // `co-operate` and `don 't` are words with a slip in the middle. So is `don;t`.
        let inside = |text: &str| marks(text).replace(['-', '‐', '‑', '\''], "");
        let is_contraction = self.new_words.len() == 1
            && self.new_words[0].contains('\'')
            && !old.contains(char::is_whitespace);
        inside(old) != inside(&self.new) && !is_contraction
    }

    /// Writes `new` instead of what the model wrote, which has other marks.
    fn leave_out_marks(&mut self, new: String) {
        let model = std::mem::replace(&mut self.new, new);
        self.left_out = Some(Correction::new(self.range.clone(), raw_marks(&model)));
        self.trimmed = true;
    }

    /// The writer's own mark with the space that the model put behind another one: `Wait!What` to
    /// `Wait. What` is a missing space too.
    fn with_missing_space(&self, original: &str) -> Option<String> {
        let old = self.old(original);
        let space = &self.new[self.new.trim_end().len()..];
        // Several marks, as in `wait...what`, are a matter of style.
        (matches!(old, "," | ";" | ":" | "." | "!" | "?")
            && !space.is_empty()
            && original[self.range.end..].starts_with(char::is_alphanumeric))
        .then(|| format!("{old}{space}"))
    }

    /// Added words without the comma that the model put in front of them, if that is the only
    /// mark that came along: `, and` becomes ` and`.
    fn without_comma(&self, original: &str) -> Option<String> {
        let (before, rest) = self.new.split_at(WORD.find(&self.new)?.start());
        let space = before.trim_start_matches(COMMAS);
        (self.old_words.is_empty()
            && !original[..self.range.start].ends_with(char::is_whitespace)
            && marks(self.old(original)).is_empty()
            && marks(rest).is_empty()
            && !space.is_empty()
            && space.trim().is_empty())
        .then(|| format!("{space}{rest}"))
    }
}

/// Renders the selected pieces and records their byte offsets in the resulting text.
fn render_pieces(
    original: &str,
    pieces: &[Piece],
    apply: impl Fn(&Piece) -> bool,
) -> (String, Vec<usize>) {
    let mut text = String::with_capacity(original.len());
    let mut end = 0;
    let mut starts = Vec::with_capacity(pieces.len());
    for piece in pieces {
        text.push_str(&original[end..piece.range.start]);
        starts.push(text.len());
        text.push_str(if apply(piece) {
            &piece.new
        } else {
            piece.old(original)
        });
        end = piece.range.end;
    }
    text.push_str(&original[end..]);
    (text, starts)
}

/// Text between words is punctuation. A word stays as written if it is casual or if the
/// model added or removed it along with punctuation.
fn hold_punctuation_and_casual_words(original: &str, pieces: &mut [Piece]) {
    // The writer's closing quotes stay put. If the model added a pair of quotes, both marks
    // stay out. An original opening quote may be outside the diff or attached to a bracket.
    let old_quotes = quote_pairs(original, &[]);
    let (model, model_starts) = render_pieces(original, pieces, |_| true);
    let new_pairs: Vec<_> = quote_pairs(&model, &[])
        .into_iter()
        .filter_map(|(open, close)| {
            let i = model_starts
                .partition_point(|&start| start <= open)
                .checked_sub(1)?;
            let piece = &pieces[i];
            let is_new = open - model_starts[i] < piece.new.len()
                && !piece.old(original).contains(APOSTROPHES);
            is_new.then_some(close)
        })
        .collect();
    for (piece, model_start) in pieces.iter_mut().zip(model_starts) {
        let old = piece.old(original);
        if old == piece.new {
            continue;
        }
        if !piece.is_word() {
            let is_word_fix = match apostrophe_change(original, piece) {
                Some(at_word_end) => {
                    at_word_end
                        && old_quotes
                            .binary_search_by_key(&piece.range.start, |&(_, close)| close)
                            .is_err()
                        && new_pairs.binary_search(&model_start).is_err()
                }
                None => raw_marks(old) == raw_marks(&piece.new),
            };
            if !is_word_fix {
                match piece.with_missing_space(original) {
                    Some(marks) => piece.leave_out_marks(marks),
                    None => piece.held = Some(HoldReason::Punctuation),
                }
            }
            continue;
        }
        // `i.e.` is the spelling of `ie`, but `US` for `U.S.` is a matter of style. So are the two
        // kinds of apostrophe.
        let loses_dots = |old: &str, new: &str| old.contains('.') && old.replace('.', "") == new;
        let same_letters = straight(old) == straight(&piece.new);
        let casual = |words: &[String]| words.iter().any(|word| english::is_casual(word));
        if casual(&piece.old_words) && !casual(&piece.new_words) {
            piece.held = Some(HoldReason::CasualWord);
        } else if same_letters || loses_dots(&piece.old_words.concat(), &piece.new_words.concat()) {
            piece.held = Some(HoldReason::Punctuation);
        } else if piece.changes_marks_between_words(original) {
            match piece.without_comma(original) {
                Some(words) => piece.leave_out_marks(words),
                None => piece.held = Some(HoldReason::Punctuation),
            }
        }
    }
}

/// If this text between words gains or loses one apostrophe and nothing else, whether that
/// apostrophe stands at the end of a word (`players' shirts`).
fn apostrophe_change(original: &str, piece: &Piece) -> Option<bool> {
    let (old, new) = (marks(piece.old(original)), marks(&piece.new));
    let count = |text: &str| text.matches('\'').count();
    if count(&old).abs_diff(count(&new)) != 1 || old.replace('\'', "") != new.replace('\'', "") {
        return None;
    }
    let with_it = if old.len() > new.len() {
        piece.old(original)
    } else {
        &piece.new
    };
    let after_a_word = original[..piece.range.start].ends_with(char::is_alphanumeric);
    Some(after_a_word && with_it.starts_with(APOSTROPHES))
}

/// Byte offsets of single-quote pairs. Report a tentative closer but leave the quote open,
/// because the caller will omit that closer.
fn quote_pairs(text: &str, tentative_closers: &[usize]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut chars = text.char_indices().peekable();
    let mut open = None;
    let mut after_word = false;
    while let Some((at, ch)) = chars.next() {
        if ch == '\n' {
            open = None;
        } else if APOSTROPHES.contains(&ch) {
            let before_word = chars
                .peek()
                .is_some_and(|&(_, next)| next.is_alphanumeric());
            match (after_word, before_word) {
                (false, true) => open = Some(at),
                (true, false) if let Some(start) = open => {
                    pairs.push((start, at));
                    if tentative_closers.binary_search(&at).is_err() {
                        open = None;
                    }
                }
                _ => {}
            }
        }
        after_word = ch.is_alphanumeric();
    }
    pairs
}

/// Check the text gram would write. A missing quote in the model's answer could make a later
/// possessive look like a closing quote. Restoring the writer's quote makes that fix safe again.
fn validate_added_apostrophes(original: &str, pieces: &mut [Piece]) {
    let added: Vec<_> = pieces
        .iter()
        .enumerate()
        .filter(|(_, piece)| {
            piece.held.is_none()
                && !piece.is_word()
                && piece.new.starts_with(APOSTROPHES)
                && !piece.old(original).starts_with(APOSTROPHES)
        })
        .map(|(i, _)| i)
        .collect();
    if added.is_empty() {
        return;
    }
    let (candidate, starts) = render_pieces(original, pieces, |piece| piece.held.is_none());
    let tentative: Vec<_> = added.iter().map(|&i| starts[i]).collect();
    let closes = quote_pairs(&candidate, &tentative);
    for i in added {
        if closes
            .binary_search_by_key(&starts[i], |&(_, close)| close)
            .is_ok()
        {
            pieces[i].held = Some(HoldReason::Punctuation);
        }
    }
}

/// Whether `short` is `long` with letters left out.
fn is_short_for(short: &str, long: &str) -> bool {
    let mut letters = long.chars();
    short
        .chars()
        .all(|letter| letters.any(|other| other == letter))
}

/// Whether a word follows on the line. A dot at the end may be a full stop.
fn has_more_on_line(original: &str, at: usize) -> bool {
    let line = original[at..].lines().next().unwrap_or_default();
    line.contains(char::is_alphanumeric)
}

/// Holds back words that depend on punctuation which was held back beside them.
fn hold_words_tied_to_punctuation(original: &str, pieces: &mut [Piece]) {
    let hold = |piece: &mut Piece, reason: HoldReason| {
        let changes = piece.held.is_none() && piece.old(original) != piece.new;
        if changes {
            piece.held = Some(reason);
        }
        changes
    };
    for index in 1..pieces.len() {
        let [a, b] = &mut pieces[index - 1..=index] else {
            continue;
        };
        if a.cluster != b.cluster {
            continue;
        }
        let (before, after) = (a.old(original), b.old(original));
        if b.held.is_some() && a.is_one_word_for_another() {
            if a.new.ends_with('.') && after.starts_with('.') && !b.new.starts_with('.') {
                // `ie.` to `i.e.`: the dot that stays is the last one of the new word.
                a.new.pop();
                b.new.insert(0, '.');
                if raw_marks(after) == raw_marks(&b.new) {
                    b.held = None;
                }
            } else if let Some(rest) = after.strip_prefix(['.', '/'])
                && rest == b.new
                && has_more_on_line(original, b.range.start + 1)
                && is_short_for(&a.old_words[0], &a.new_words[0])
            {
                // Only the mark goes, so it belongs to the word: `approx. ten` to
                // `approximately ten`.
                hold(a, HoldReason::Punctuation);
            }
        }
        // And `'til` to `until`, but not the first word in quotes.
        if a.held.is_some()
            && before.ends_with(APOSTROPHES)
            && !a.new.ends_with(APOSTROPHES)
            && b.is_word()
            && b.new_words.concat().ends_with(&b.old_words.concat())
        {
            hold(b, HoldReason::Punctuation);
        }
    }
    // A word that stays out or stays in can take others with it.
    let words: Vec<usize> = (0..pieces.len())
        .filter(|&index| pieces[index].is_word())
        .collect();
    let mut waiting: Vec<usize> = (0..words.len()).collect();
    while let Some(at) = waiting.pop() {
        let piece = &pieces[words[at]];
        let reason = match piece.held {
            Some(HoldReason::Punctuation) if piece.adds_or_drops_words() => HoldReason::Punctuation,
            // From `I kinda worry` to `I'm rather worried`: `I'm` came with `worried`.
            Some(HoldReason::CasualWord)
                if !piece.old_words.iter().all(|word| english::is_casual(word)) =>
            {
                HoldReason::CasualWord
            }
            _ => continue,
        };
        // From `can not, go` to `can't go`: if `not` stays, so does `can`. `cant` to `can't` is
        // right with or without it.
        let beside = [at.checked_sub(1), Some(at + 1)]
            .into_iter()
            .flatten()
            .filter(|&other| {
                words.get(other).is_some_and(|&other| {
                    let other = &pieces[other];
                    other.cluster == piece.cluster && !other.only_gets_an_apostrophe()
                })
            });
        // A word that moved is in one place only.
        let moved = (0..words.len()).filter(|&other| {
            let other = &pieces[words[other]];
            piece.has_a_word_moved_to(other) || other.has_a_word_moved_to(piece)
        });
        for other in beside.chain(moved).collect::<Vec<_>>() {
            if hold(&mut pieces[words[other]], reason) {
                waiting.push(other);
            }
        }
    }
}

/// After a held-back full stop, the next word keeps its first letter as written, so `fine thanks`
/// never becomes `fine Thanks`.
fn keep_first_letters(original: &str, pieces: &mut [Piece]) {
    // Where the held-back marks end, and whether they end a sentence in one version only.
    let mut held_until = None;
    for piece in pieces {
        let follows = held_until.filter(|&(end, _)| {
            // A new line can start with a capital without a full stop before it.
            !original[end..piece.range.start].contains(|c: char| c.is_alphanumeric() || c == '\n')
        });
        if let Some((_, moves_end)) = follows
            && piece.held.is_none()
            && piece.is_word()
        {
            if piece.new_words.is_empty() {
                held_until = Some((piece.range.end, moves_end));
                continue;
            }
            if moves_end && piece.is_one_word_for_another() && piece.is_unrelated_word() {
                // From `my sister, who knows` to `my sister. She knows`: without the full stop,
                // `she` does not fit.
                piece.held = Some(HoldReason::Punctuation);
                piece.needs_sentence_break = true;
                held_until = None;
                continue;
            }
            match in_the_writers_case(piece.old(original), &piece.new) {
                Some(new) => {
                    piece.trimmed |= new != piece.new;
                    piece.new = new;
                }
                None => piece.held = Some(HoldReason::Punctuation),
            }
        }
        let old = piece.old(original);
        // What the model wrote here, if gram writes something else.
        let model = match (&piece.held, &piece.left_out) {
            (Some(HoldReason::Punctuation), _) => Some(piece.new.as_str()),
            (None, Some(marks)) if !piece.is_word() => Some(marks.replacement.as_str()),
            _ => None,
        };
        if let Some(model) = model
            && moves_sentence_start(old, model)
        {
            let ends = |text: &str| marks(text).contains(['.', '!', '?', ';', '。', '！', '？']);
            let end = piece.range.start + old.trim_end().len();
            held_until = Some((end, ends(old) != ends(model)));
        } else if piece.is_word() {
            held_until = None;
        }
    }
}

/// Keep a run of changed words together if it rewrites a casual form or follows a new sentence
/// break. A word that stays as written, or punctuation between the words, ends the run.
fn hold_linked_rewrites(original: &str, pieces: &mut [Piece]) {
    let part_of_rewrite = |piece: &Piece| {
        if piece.is_word() {
            piece.old(original) != piece.new
        } else {
            piece.old(original).trim().is_empty() && piece.new.trim().is_empty()
        }
    };
    for group in pieces
        .chunk_by_mut(|a, b| a.cluster == b.cluster && part_of_rewrite(a) && part_of_rewrite(b))
    {
        let reason = group.iter().find_map(|piece| {
            piece
                .held
                .filter(|&reason| reason == HoldReason::CasualWord || piece.needs_sentence_break)
        });
        if let Some(reason) = reason {
            for piece in group {
                if piece.held.is_none() && piece.is_word() && !piece.is_independent_spelling() {
                    piece.held = Some(reason);
                }
            }
        }
    }
}

/// Whether the next word starts a sentence in only one of the two versions. Every mark but a
/// comma or a dash may start one, also a quote.
fn moves_sentence_start(old: &str, new: &str) -> bool {
    let may_start = |text: &str| marks(text).contains(|c| !INSIDE_A_SENTENCE.contains(&c));
    let surely_ends = |text: &str| {
        let text = text.trim_end();
        text.ends_with(['.', '!', '?']) && !text.ends_with("..")
    };
    (may_start(old) || may_start(new)) && !(surely_ends(old) && surely_ends(new))
}

/// `new` with its first letter in the case of the first letter of `old`. `None` if that takes
/// more than a change of case.
fn in_the_writers_case(old: &str, new: &str) -> Option<String> {
    let first = new.chars().next()?;
    let Some(was) = old.chars().next() else {
        // Nothing shows how the writer would have written an added word.
        return (!first.is_uppercase()).then(|| new.to_owned());
    };
    let rest = &new[first.len_utf8()..];
    let same_case =
        was.is_lowercase() == first.is_lowercase() && was.is_uppercase() == first.is_uppercase();
    // `NASA` and the English `I` have a capital wherever they stand.
    if same_case
        || !was.is_alphabetic()
        || first.is_uppercase()
            && (rest.contains(char::is_uppercase) || english::is_always_capital(new))
    {
        return Some(new.to_owned());
    }
    if key(old) == key(new) {
        return Some(old.to_owned());
    }
    if was.to_uppercase().eq(first.to_uppercase()) {
        // The writer's own letter: in Turkish, `I` is the capital of `ı`.
        return Some(format!("{was}{rest}"));
    }
    let mut letter = first.to_string();
    letter = if was.is_lowercase() {
        letter.to_lowercase()
    } else {
        letter.to_uppercase()
    };
    (letter.chars().count() == 1).then(|| format!("{letter}{rest}"))
}

fn straight(text: &str) -> String {
    text.replace(APOSTROPHES, "'")
}

/// Lower case, with straight apostrophes.
fn key(word: &str) -> String {
    straight(word).to_lowercase()
}

/// The characters of `text` that are neither spaces nor in a word, with straight apostrophes.
fn marks(text: &str) -> String {
    straight(&raw_marks(text))
}

fn raw_marks(text: &str) -> String {
    NO_MARK.replace_all(text, "").into_owned()
}

/// Splits an edit into words that changed, and the text between them.
fn split(original: &str, edit: &Correction, index: usize) -> Vec<Piece> {
    let old_text = &original[edit.range.clone()];
    let new_text = edit.replacement.as_str();
    let ranges = |text| -> Vec<_> { WORD.find_iter(text).map(|word| word.range()).collect() };
    let (old, new): (Vec<Range<usize>>, Vec<Range<usize>>) = (ranges(old_text), ranges(new_text));
    let keys = |text: &str, words: &[Range<usize>]| -> Vec<String> {
        words.iter().map(|word| key(&text[word.clone()])).collect()
    };
    let (old_keys, new_keys) = (keys(old_text, &old), keys(new_text, &new));
    let mut pieces = Vec::new();
    let mut at = (0, 0);
    let mut push = |to: (usize, usize), a: Range<usize>, b: Range<usize>| {
        if at != to {
            pieces.push(Piece {
                range: edit.range.start + at.0..edit.range.start + to.0,
                new: new_text[at.1..to.1].to_owned(),
                old_words: old_keys[a].to_vec(),
                new_words: new_keys[b].to_vec(),
                cluster: index,
                held: None,
                needs_sentence_break: false,
                trimmed: false,
                left_out: None,
            });
            at = to;
        }
    };
    let start_of = |words: &[Range<usize>], next: usize, length: usize| {
        words.get(next).map_or(length, |word| word.start)
    };
    for (a, b) in groups(&old_keys, &new_keys) {
        if a.is_empty() || b.is_empty() {
            // Without words on one side there is no telling which spaces and marks belong to the
            // word, so the text around it goes with it.
            let to = (
                start_of(&old, a.end, old_text.len()),
                start_of(&new, b.end, new_text.len()),
            );
            push(to, a, b);
        } else {
            push((old[a.start].start, new[b.start].start), 0..0, 0..0);
            push((old[a.end - 1].end, new[b.end - 1].end), a, b);
        }
    }
    push((old_text.len(), new_text.len()), 0..0, 0..0);
    pieces
}

/// Which words of `old` became which words of `new`, in order. A word that has no counterpart
/// forms one group with the changed words beside it, because they may depend on each other
/// (`gonna` to `going to`). A corrected spelling stands by itself.
fn groups(old: &[String], new: &[String]) -> Vec<(Range<usize>, Range<usize>)> {
    let mut groups: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    // Whether the last group changed, and whether it holds a word without a counterpart.
    let mut last = (false, false);
    for (a, b) in align(old, new) {
        let (a, b) = (i..i + a, j..j + b);
        (i, j) = (a.end, b.end);
        let alone = a.is_empty() || b.is_empty();
        let changed = alone || !is_respelling(&old[a.clone()], &new[b.clone()]);
        match groups.last_mut() {
            Some(group) if changed && last.0 && (alone || last.1) => {
                group.0.end = a.end;
                group.1.end = b.end;
                last.1 = true;
            }
            _ => {
                groups.push((a, b));
                last = (changed, alone);
            }
        }
    }
    groups
}

/// The same word, or the same letters with a typo and other word breaks.
fn is_respelling(old: &[String], new: &[String]) -> bool {
    old == new
        || char_similarity(&old.concat(), &new.concat()) >= RESPELLING_SIMILARITY
            && !old.iter().any(|word| english::is_casual(word))
}

/// The cheapest steps from `old` to `new`, each as a number of words on both sides.
fn align(old: &[String], new: &[String]) -> Vec<(usize, usize)> {
    const ALONE: f64 = 0.75;
    const OTHER_BREAKS: f64 = 0.3;
    /// `alot` to `a lot` and `co-lorful` to `colourful`, but not `the there` to `there`.
    const JOINED_SIMILARITY: f64 = 0.8;
    const MOST_PARTS: usize = 3;
    // `steps[i][j]` is the first step from `old[i..]` to `new[j..]`, with the cost of them all.
    let mut steps = vec![vec![(0.0, (0, 0)); new.len() + 1]; old.len() + 1];
    for i in (0..=old.len()).rev() {
        for j in (0..=new.len()).rev() {
            let one = (1, 1);
            let sizes = [one, (1, 0), (0, 1)]
                .into_iter()
                .chain((2..=MOST_PARTS).flat_map(|parts| [(parts, 1), (1, parts)]));
            steps[i][j] = sizes
                .filter_map(|size| {
                    let (a, b) = (old.get(i..i + size.0)?, new.get(j..j + size.1)?);
                    let cost = if a.is_empty() || b.is_empty() {
                        ALONE
                    } else if a == b {
                        0.0
                    } else {
                        let similarity = char_similarity(&a.concat(), &b.concat());
                        if size == one {
                            1.5 - similarity
                        } else if similarity >= JOINED_SIMILARITY
                            && !a.iter().any(|word| b.contains(word))
                        {
                            OTHER_BREAKS + 1.0 - similarity
                        } else {
                            return None;
                        }
                    };
                    Some((cost + steps[i + size.0][j + size.1].0, size))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap_or_default();
        }
    }
    let (mut i, mut j) = (0, 0);
    std::iter::from_fn(|| {
        let step = steps[i][j].1;
        (i, j) = (i + step.0, j + step.1);
        (step != (0, 0)).then_some(step)
    })
    .collect()
}

/// The pieces that still change something, with touching ones joined to one edit.
fn join(original: &str, pieces: &[&Piece]) -> Vec<Correction> {
    let mut edits: Vec<Correction> = Vec::new();
    for piece in pieces {
        if piece.held.is_some() || piece.old(original) == piece.new {
            continue;
        }
        match edits.last_mut() {
            Some(last) if last.range.end == piece.range.start => {
                last.range.end = piece.range.end;
                last.replacement.push_str(&piece.new);
            }
            _ => edits.push(Correction::new(piece.range.clone(), piece.new.as_str())),
        }
    }
    edits
        .into_iter()
        .filter_map(|edit| trim_shared_outer_whitespace(original, edit.range, &edit.replacement))
        .map(|(range, replacement)| Correction::new(range, replacement))
        .collect()
}
