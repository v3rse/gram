//! Decides which edits of a local model gram applies on its own.
//!
//! [`diff_llm_corrections`](super::diff_llm_corrections) says which edits are safe to make. A small
//! local model also makes safe edits that nobody asked for. This step holds those back, and the
//! caller can count them or offer them another way. It only ever removes a part of an edit, so the
//! result is never further from the original than the model's answer.
//!
//! The rules need no language. What they must know about English is in [`english`].

use std::{collections::HashSet, ops::Range};

use super::{Token, char_similarity, drop_edits_assembling_structured_literals, tokenize};
use crate::{Correction, protected::introduces_protected_syntax};

mod english;

/// Two words that share fewer letters than this are different words, not two spellings or forms of
/// one word.
const SAME_WORD_SIMILARITY: f64 = 0.4;

/// From here on, a changed word is the same word spelled or inflected another way.
const RESPELLING_SIMILARITY: f64 = 0.6;

/// Why gram holds an edit back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HoldReason {
    /// Only punctuation changes. An added or removed apostrophe is a word fix.
    Punctuation,
    /// A casual word the writer chose is made formal, such as `gonna` to `going to`.
    CasualWord,
    /// A word that carries meaning disappears.
    DroppedWord,
    /// A word gives way to an unrelated one.
    OtherWord,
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
    let moved = Moved::find(&pieces);
    for piece in &mut pieces {
        piece.held = piece.hold_reason(original, &moved);
    }
    hold_linked_grammar(original, &mut pieces);
    keep_first_letters(original, &mut pieces);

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
        }
        if parts.iter().any(|part| part.held.is_some() || part.recased) {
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

/// Edits with only spaces between them, each as one edit and as they were. The diff can split one
/// change at a space (`gonna see` to `going to see`).
fn clusters(original: &str, edits: Vec<Correction>) -> Vec<(Correction, Vec<Correction>)> {
    let mut clusters: Vec<(Correction, Vec<Correction>)> = Vec::new();
    for edit in edits {
        if let Some((whole, parts)) = clusters.last_mut()
            && let Some(gap) = original.get(whole.range.end..edit.range.start)
            && gap.trim().is_empty()
            && !gap.contains('\n')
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

/// Holds back a changed grammar word next to a held-back [`HoldReason::OtherWord`], because the
/// model changed it to suit its own word: `a nice idea` to `an excellent idea` must not leave
/// `an nice idea`.
fn hold_linked_grammar(original: &str, pieces: &mut [Piece]) {
    let is_grammar_change = |piece: &Piece| {
        let mut words = piece.old_words.iter().chain(&piece.new_words);
        piece.held.is_none()
            && piece.is_word
            && piece.old(original) != piece.new
            && words.all(|word| english::is_grammar_word(word) && !english::is_negation(word))
    };
    let side_by_side = |a: &Piece, b: &Piece| {
        let between = &original[a.range.end..b.range.start];
        !between.contains('\n') && between.trim().is_empty()
    };
    let words: Vec<usize> = (0..pieces.len()).filter(|&i| pieces[i].is_word).collect();
    let mut linked = Vec::new();
    for pair in words.windows(2) {
        let (a, b) = (&pieces[pair[0]], &pieces[pair[1]]);
        if !side_by_side(a, b) {
            continue;
        }
        if a.held == Some(HoldReason::OtherWord) && is_grammar_change(b) {
            linked.push(pair[1]);
        }
        if b.held == Some(HoldReason::OtherWord) && is_grammar_change(a) {
            linked.push(pair[0]);
        }
    }
    for index in linked {
        pieces[index].held = Some(HoldReason::OtherWord);
    }
}

/// After a held-back full stop or dropped word, the next word keeps its first letter as written,
/// so `fine thanks` never becomes `fine Thanks`.
fn keep_first_letters(original: &str, pieces: &mut [Piece]) {
    let mut held_until = None;
    for piece in pieces {
        if piece.is_word
            && piece.held != Some(HoldReason::DroppedWord)
            && let Some(end) = held_until.take()
            && !original[end..piece.range.start].contains(char::is_alphanumeric)
        {
            // An added word takes its case from the word it was put in front of.
            let next = original[piece.range.start..].trim_start();
            let as_written = with_first_letter_of(next, &piece.new);
            piece.recased = as_written != piece.new;
            piece.new = as_written;
        }
        let ends_sentence = |text: &str| text.contains(['.', '!', '?', '…', ':', '。', '！', '？']);
        let moves_capital = match piece.held {
            Some(HoldReason::DroppedWord) => true,
            Some(HoldReason::Punctuation) => {
                ends_sentence(piece.old(original)) || ends_sentence(&piece.new)
            }
            _ => false,
        };
        if moves_capital {
            held_until = Some(piece.range.end);
        }
    }
}

/// A part of an edit that gram applies or holds back as a whole.
#[derive(Debug)]
struct Piece {
    range: Range<usize>,
    new: String,
    /// Holds a word on either side. Otherwise this is the text between two words.
    is_word: bool,
    old_words: Vec<String>,
    new_words: Vec<String>,
    /// Which of the [`clusters`] it is a part of.
    cluster: usize,
    held: Option<HoldReason>,
    /// Its first letter went back to the writer's case.
    recased: bool,
}

impl Piece {
    fn old<'a>(&self, original: &'a str) -> &'a str {
        &original[self.range.clone()]
    }

    fn hold_reason(&self, original: &str, moved: &Moved) -> Option<HoldReason> {
        let (old, new) = (&self.old_words, &self.new_words);
        if self.old(original) == self.new {
            return None;
        }
        if same_but_for_punctuation(self.old(original), &self.new) {
            return Some(HoldReason::Punctuation);
        }
        // A "not" can be tied to a change elsewhere in the sentence (`are ... not` to `aren't`),
        // and so can a word that moved. Holding back one half would change the meaning.
        if old.is_empty()
            || old.iter().chain(new).any(|word| english::is_negation(word))
            || old.iter().chain(new).any(|word| moved.0.contains(word))
        {
            return None;
        }
        if old
            .iter()
            .any(|word| english::is_casual(word) && !new.contains(word))
        {
            return Some(HoldReason::CasualWord);
        }
        if new.is_empty() {
            let says_something = |word: &String| {
                !english::is_grammar_word(word) && !repeats_neighbour(original, &self.range, word)
            };
            return old
                .iter()
                .any(says_something)
                .then_some(HoldReason::DroppedWord);
        }
        let related = |a: &String, b: &String| {
            char_similarity(a, b) >= SAME_WORD_SIMILARITY
                || english::same_family(a, b)
                || english::same_family(b, a)
        };
        let replaced = |words: &[String], by: &[String]| {
            words.iter().any(|word| {
                !english::is_grammar_word(word) && !by.iter().any(|other| related(word, other))
            })
        };
        let unrelated = char_similarity(&old.concat(), &new.concat()) < SAME_WORD_SIMILARITY
            && !old.iter().any(|a| new.iter().any(|b| related(a, b)))
            || replaced(old, new) && replaced(new, old);
        unrelated.then_some(HoldReason::OtherWord)
    }
}

/// Words that one piece removes and another one adds.
struct Moved(HashSet<String>);

impl Moved {
    fn find(pieces: &[Piece]) -> Self {
        let mut removed = HashSet::new();
        let mut added = HashSet::new();
        for Piece {
            old_words,
            new_words,
            ..
        } in pieces
        {
            removed.extend(old_words.iter().filter(|word| !new_words.contains(word)));
            added.extend(new_words.iter().filter(|word| !old_words.contains(word)));
        }
        Self(
            removed
                .intersection(&added)
                .map(|&word| word.clone())
                .collect(),
        )
    }
}

/// Lower case, with straight apostrophes.
fn key(word: &str) -> String {
    straight(word).to_lowercase()
}

fn straight(text: &str) -> String {
    text.replace(['’', '‘'], "'")
}

/// Whether both hold the same letters and the same apostrophes, and differ in more than spaces.
/// `well,` and `well;` do, and so do `don’t` and `don't`. A space alone is a typing slip.
fn same_but_for_punctuation(old: &str, new: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        tokenize(text)
            .iter()
            .filter(|token| token.is_word || matches!(token.text, "'" | "’" | "‘"))
            .map(|token| straight(token.text))
            .collect()
    };
    let without_spaces =
        |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
    words(old) == words(new) && without_spaces(old) != without_spaces(new)
}

/// Whether the word before or after `range` is `word` too, as in `the the`.
fn repeats_neighbour(original: &str, range: &Range<usize>, word: &str) -> bool {
    let is_same = |token: &Token<'_>| key(token.text) == word;
    let line = |text: &str| !text.contains('\n');
    let (before, after) = (
        tokenize(&original[..range.start]),
        tokenize(&original[range.end..]),
    );
    let previous = before.iter().rev().find(|token| token.is_word);
    let next = after.iter().find(|token| token.is_word);
    previous.is_some_and(|t| is_same(t) && line(&original[t.range.end..range.start]))
        || next.is_some_and(|t| is_same(t) && line(&original[range.end..][..t.range.start]))
}

/// `new` with its first letter in the case of the first letter of `old`.
fn with_first_letter_of(old: &str, new: &str) -> String {
    let word = new.trim_start();
    let (Some(was), Some(first)) = (old.chars().next(), word.chars().next()) else {
        return new.to_owned();
    };
    let (space, rest) = (&new[..new.len() - word.len()], &word[first.len_utf8()..]);
    if was.is_lowercase() && first.is_uppercase() && !english::is_always_capital(word) {
        format!("{space}{}{rest}", first.to_lowercase())
    } else if was.is_uppercase() && first.is_lowercase() {
        format!("{space}{}{rest}", first.to_uppercase())
    } else {
        new.to_owned()
    }
}

/// Splits an edit into words that changed, and the text between them.
fn split(original: &str, edit: &Correction, index: usize) -> Vec<Piece> {
    let old_text = &original[edit.range.clone()];
    let (old, new) = (tokenize(old_text), tokenize(&edit.replacement));
    let old: Vec<_> = old.iter().filter(|token| token.is_word).collect();
    let new: Vec<_> = new.iter().filter(|token| token.is_word).collect();
    let keys = |words: &[&Token<'_>]| -> Vec<String> {
        words.iter().map(|token| key(token.text)).collect()
    };
    let (old_keys, new_keys) = (keys(&old), keys(&new));
    let piece =
        |from: (usize, usize), to: (usize, usize), a: Range<usize>, b: Range<usize>| Piece {
            range: edit.range.start + from.0..edit.range.start + to.0,
            new: edit.replacement[from.1..to.1].to_owned(),
            is_word: !a.is_empty() || !b.is_empty(),
            old_words: old_keys[a].to_vec(),
            new_words: new_keys[b].to_vec(),
            cluster: index,
            held: None,
            recased: false,
        };
    let mut pieces = Vec::new();
    let mut at = (0, 0);
    for (a, b) in groups(&old_keys, &new_keys) {
        // Without words on one side there is no telling which spaces belong to the word, so the
        // text around it goes with it.
        let alone = a.is_empty() || b.is_empty();
        let end_of = |words: &[&Token<'_>], next: usize, length: usize| {
            words.get(next).map_or(length, |token| token.range.start)
        };
        let (start, end) = if alone {
            let end = (
                end_of(&old, a.end, old_text.len()),
                end_of(&new, b.end, edit.replacement.len()),
            );
            (at, end)
        } else {
            let mut end = (old[a.end - 1].range.end, new[b.end - 1].range.end);
            // The last full stop of `i.e.` belongs to the word.
            if b.len() > 1
                && edit.replacement[new[b.end - 2].range.end..].starts_with('.')
                && new[b.end - 1].range.start == new[b.end - 2].range.end + 1
                && edit.replacement[end.1..].starts_with('.')
            {
                end.1 += 1;
            }
            ((old[a.start].range.start, new[b.start].range.start), end)
        };
        if at != start {
            pieces.push(piece(at, start, 0..0, 0..0));
        }
        // An added word can bring punctuation along (`it broke. Please send help`).
        let added = &edit.replacement[start.1..end.1];
        let (mut from, mut to) = (start, end);
        if a.is_empty() && old_text[start.0..end.0].trim().is_empty() {
            let words = new[b.start].range.start - start.1..new[b.end - 1].range.end - start.1;
            from.1 += added[..words.start].trim_end().len();
            to.1 -= added[words.end..].trim_start().len();
            if added[..words.start].trim().is_empty() {
                from = start;
            }
            if added[words.end..].trim().is_empty() {
                to = end;
            }
        }
        if from != start {
            pieces.push(piece(start, from, 0..0, 0..0));
        }
        pieces.push(piece(from, to, a, b));
        if to != end {
            pieces.push(piece(to, end, 0..0, 0..0));
        }
        at = end;
    }
    if at != (old_text.len(), edit.replacement.len()) {
        pieces.push(piece(
            at,
            (old_text.len(), edit.replacement.len()),
            0..0,
            0..0,
        ));
    }
    pieces
}

/// Which words of `old` became which words of `new`, in order. A word that has no counterpart
/// forms one group with the changed words beside it, because they may depend on each other
/// (`is not` to `isn't`). A corrected spelling stands by itself.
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
    char_similarity(&old.concat(), &new.concat()) >= RESPELLING_SIMILARITY
        && !old.iter().any(|word| english::is_casual(word))
}

/// The cheapest steps from `old` to `new`, each as a number of words on both sides.
fn align(old: &[String], new: &[String]) -> Vec<(usize, usize)> {
    const ALONE: f64 = 0.75;
    const OTHER_BREAKS: f64 = 0.3;
    /// `alot` to `a lot` and `co-lorful` to `colourful`, but not `the there` to `there`.
    const JOINED_SIMILARITY: f64 = 0.8;
    const MOST_PARTS: usize = 3;
    let pair_cost = |old: &String, new: &String| {
        if old == new {
            0.0
        } else if english::same_family(old, new) {
            0.5
        } else {
            1.5 - char_similarity(old, new)
        }
    };
    let mut costs = vec![vec![(0.0, (0, 0)); new.len() + 1]; old.len() + 1];
    for i in (0..=old.len()).rev() {
        for j in (0..=new.len()).rev() {
            let mut options = Vec::new();
            if i < old.len() && j < new.len() {
                options.push((pair_cost(&old[i], &new[j]), (1, 1)));
            }
            if i < old.len() {
                options.push((ALONE, (1, 0)));
            }
            if j < new.len() {
                options.push((ALONE, (0, 1)));
            }
            for parts in 2..=MOST_PARTS {
                for step in [(parts, 1), (1, parts)] {
                    let (Some(a), Some(b)) = (old.get(i..i + step.0), new.get(j..j + step.1))
                    else {
                        continue;
                    };
                    let similarity = char_similarity(&a.concat(), &b.concat());
                    if similarity >= JOINED_SIMILARITY && !a.iter().any(|word| b.contains(word)) {
                        options.push((OTHER_BREAKS + 1.0 - similarity, step));
                    }
                }
            }
            costs[i][j] = options
                .into_iter()
                .map(|(cost, step)| (cost + costs[i + step.0][j + step.1].0, step))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap_or_default();
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut steps = Vec::new();
    while i < old.len() || j < new.len() {
        let step = costs[i][j].1;
        steps.push(step);
        i += step.0;
        j += step.1;
    }
    steps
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
}
