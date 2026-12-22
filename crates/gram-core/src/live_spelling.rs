//! Live spelling: one quiet suggestion for the word the writer just finished.
//!
//! [`LiveSpelling`] follows one text field. It owns no field and no engine: the caller
//! reports each edit, runs the local spelling check that [`LiveSpelling::edit`] asks
//! for, and passes the result back. Nothing changes the text until the writer accepts.
//! Settings uses it for Writing → Try it here. A later cross-app controller can reuse it
//! behind its own opt-in.
//!
//! A suggestion the writer keeps, and a fix the writer undoes, stay attached to that
//! occurrence of the word. The occurrence moves with edits before it and ends when the
//! word itself changes. The same word elsewhere is still checked.

use std::{collections::HashSet, ops::Range};

use crate::{
    Correction, SurfaceError, TextFix, apply_corrections_to_text, protected::ProtectedText,
};

/// One word in the text, in UTF-8 byte offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Occurrence {
    range: Range<usize>,
    word: String,
}

/// The suggestion shown for the word just finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveOffer {
    /// Where the misspelled word sits in the current text, in UTF-8 bytes.
    pub range: Range<usize>,
    pub original: String,
    pub replacement: String,
    /// The whitespace-separated run around the word when the offer was made. Any change
    /// to it withdraws the offer, because it can change what counts as Protected text.
    token: Occurrence,
}

/// A spelling check that [`LiveSpelling::edit`] asks the caller to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveRequest {
    revision: u64,
    /// The whole text to check. Only the finished word can produce an offer.
    pub text: String,
    /// The finished word, in UTF-8 bytes of `text`.
    pub word: Range<usize>,
}

/// An accepted suggestion that Undo can still restore.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Accepted {
    /// The replacement as it sits in the current text.
    written: Occurrence,
    original: String,
    /// The whitespace-separated run around the replacement. Undo is refused once it
    /// changes, because the change can make it Protected text, such as a domain.
    token: Occurrence,
}

/// A word the writer kept, with the exact replacement they turned down.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Kept {
    occurrence: Occurrence,
    replacement: String,
}

/// Live spelling state for one text field. See the module docs.
#[derive(Clone, Debug, Default)]
pub struct LiveSpelling {
    text: String,
    revision: u64,
    focused: bool,
    offer: Option<LiveOffer>,
    accepted: Option<Accepted>,
    /// Edits the writer turned down. No check suggests that edit at that occurrence again.
    kept: Vec<Kept>,
    /// Occurrences already checked live. An unchanged one is not checked again.
    checked: Vec<Occurrence>,
    /// The Personal Dictionary, lowercase, for the Protected text check before a write.
    dictionary: HashSet<String>,
}

impl LiveSpelling {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            focused: true,
            ..Self::default()
        }
    }

    /// Start again on `text`, forgetting every kept word and pending result. The revision
    /// keeps counting up, so a result for a request made before the reset is dropped.
    pub fn reset(&mut self, text: impl Into<String>) {
        let (focused, revision) = (self.focused, self.revision);
        *self = Self::new(text);
        self.focused = focused;
        self.revision = revision + 1;
    }

    /// Use the current Personal Dictionary for the Protected text check before Accept and
    /// Undo write.
    /// Copy `words` (stored lowercase, as the config keeps them) only when they changed.
    pub fn sync_dictionary(&mut self, words: &HashSet<String>) {
        if *words != self.dictionary {
            self.set_dictionary(words.iter().cloned());
        }
    }

    pub fn set_dictionary(&mut self, words: impl IntoIterator<Item = String>) {
        let words: HashSet<String> = words.into_iter().map(|word| word.to_lowercase()).collect();
        if words != self.dictionary {
            self.dictionary = words;
        }
    }

    /// Whether `range` of `text` touches Protected text under the current rules.
    fn protected(&self, text: &str, range: &Range<usize>) -> bool {
        ProtectedText::new(text, &self.dictionary).touches_hard(range)
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn offer(&self) -> Option<&LiveOffer> {
        self.offer.as_ref()
    }

    /// The last accepted suggestion, as `(original, replacement)`, while Undo can restore it.
    /// This is the one eligibility check for the Undo control, the shortcut and the write:
    /// the fix is unchanged, the text around it is unchanged, and neither the current word
    /// nor the restored one touches Protected text with the current Dictionary.
    pub fn undoable(&self) -> Option<(&str, &str)> {
        self.accepted
            .as_ref()
            .filter(|accepted| {
                let range = &accepted.written.range;
                let mut restored = self.text.clone();
                restored.replace_range(range.clone(), &accepted.original);
                is_whole(&self.text, &accepted.written)
                    && is_token(&self.text, &accepted.token)
                    && !self.protected(&self.text, range)
                    && !self.protected(
                        &restored,
                        &(range.start..range.start + accepted.original.len()),
                    )
            })
            .map(|accepted| (accepted.original.as_str(), accepted.written.word.as_str()))
    }

    /// Hide the offer while the field has no focus. Results that arrive meanwhile are dropped.
    pub fn set_focused(&mut self, focused: bool) {
        if !focused {
            self.offer = None;
            self.revision += 1;
        }
        self.focused = focused;
    }

    /// Record the field's new text. Returns the check to run when a word was just finished
    /// by a space or punctuation and that occurrence was not already checked unchanged.
    /// Prefer [`LiveSpelling::edit_at`] when the caret is known: the same text can come
    /// from edits in different places.
    pub fn edit(&mut self, next: &str) -> Option<LiveRequest> {
        let change = change_between(&self.text, next);
        self.record(next, change)
    }

    /// Like [`LiveSpelling::edit`], with the caret's UTF-8 byte offset in `next` after the
    /// edit. The edit is taken to end at the caret, so typing a word just before the same
    /// word moves the tracked one instead of being mistaken for a change inside it.
    pub fn edit_at(&mut self, next: &str, caret: usize) -> Option<LiveRequest> {
        let change =
            change_at(&self.text, next, caret).unwrap_or_else(|| change_between(&self.text, next));
        self.record(next, change)
    }

    fn record(&mut self, next: &str, change: Change) -> Option<LiveRequest> {
        if next == self.text {
            return None;
        }
        self.text = next.to_owned();
        self.revision += 1;
        let text = &self.text;
        // Letters added right after a word change it. Letters typed right before it are
        // usually a new word that a space will separate, so the occurrence waits; it only
        // counts while it stands alone (see `is_kept`).
        let follow = |occurrence: &Occurrence| {
            let moved = shift(&occurrence.range, &change)?;
            let moved = Occurrence {
                range: moved,
                word: occurrence.word.clone(),
            };
            let extended = change.start == occurrence.range.end && !is_whole(text, &moved);
            (text.get(moved.range.clone()) == Some(moved.word.as_str()) && !extended)
                .then_some(moved)
        };
        self.kept = self
            .kept
            .iter()
            .filter_map(|kept| {
                Some(Kept {
                    occurrence: follow(&kept.occurrence)?,
                    replacement: kept.replacement.clone(),
                })
            })
            .collect();
        self.checked = self.checked.iter().filter_map(follow).collect();
        self.offer = self.offer.take().and_then(|offer| {
            let range = shift(&offer.range, &change)?;
            let token = Occurrence {
                range: shift(&offer.token.range, &change)?,
                word: offer.token.word.clone(),
            };
            (text.get(range.clone()) == Some(offer.original.as_str()) && is_token(text, &token))
                .then_some(LiveOffer {
                    range,
                    token,
                    ..offer
                })
        });
        self.accepted = self.accepted.take().and_then(|accepted| {
            Some(Accepted {
                written: follow(&accepted.written)?,
                token: Occurrence {
                    range: shift(&accepted.token.range, &change)?,
                    word: accepted.token.word,
                },
                original: accepted.original,
            })
        });
        if !self.focused {
            return None;
        }
        let word = finished_word(text, &change)?;
        let occurrence = Occurrence {
            word: text[word.clone()].to_owned(),
            range: word.clone(),
        };
        if self.checked.contains(&occurrence) {
            return None;
        }
        self.checked.push(occurrence);
        Some(LiveRequest {
            revision: self.revision,
            text: text.clone(),
            word,
        })
    }

    /// Take the result of `request`. A result for older text, or one that arrives while the
    /// field has no focus, is dropped. Returns the offer it made, if any.
    pub fn answer(
        &mut self,
        request: &LiveRequest,
        result: Result<Vec<Correction>, SurfaceError>,
    ) -> Option<&LiveOffer> {
        if request.revision != self.revision || request.text != self.text || !self.focused {
            return None;
        }
        let offer = result.ok()?.into_iter().rev().find_map(|correction| {
            let range = correction.range;
            let inside = request.word.start <= range.start && range.end <= request.word.end;
            let original = self.text.get(range.clone())?;
            let real = inside && !range.is_empty() && correction.replacement != original;
            (real && !self.is_kept(&range, &correction.replacement)).then(|| LiveOffer {
                original: original.to_owned(),
                replacement: correction.replacement,
                token: token_around(&self.text, &range),
                range,
            })
        })?;
        // A new offer leaves the last accepted fix undoable.
        self.offer = Some(offer);
        self.offer.as_ref()
    }

    /// Apply the offer. Returns the new text for the field.
    pub fn accept(&mut self) -> Option<String> {
        let offer = self.offer.take()?;
        if self.text.get(offer.range.clone()) != Some(offer.original.as_str())
            || !is_token(&self.text, &offer.token)
            || self.protected(&self.text, &offer.range)
        {
            return None;
        }
        let next = self.replaced(&offer.range, &offer.replacement)?;
        let written = Occurrence {
            range: offer.range.start..offer.range.start + offer.replacement.len(),
            word: offer.replacement.clone(),
        };
        self.checked
            .retain(|checked| checked.range != written.range);
        self.checked.push(written.clone());
        self.accepted = Some(Accepted {
            token: token_around(&self.text, &written.range),
            written,
            original: offer.original,
        });
        Some(next)
    }

    /// Check the offer against a fresh check of the current text before accepting it. The
    /// offer survives only if that check still proposes the same edit; otherwise it is
    /// withdrawn, for example because the word became Protected text or a Dictionary word.
    pub fn confirm(&mut self, result: Result<Vec<Correction>, SurfaceError>) -> bool {
        let Some(offer) = &self.offer else {
            return false;
        };
        let still = result.is_ok_and(|corrections| {
            corrections.iter().any(|correction| {
                correction.range == offer.range && correction.replacement == offer.replacement
            })
        });
        if !still {
            self.offer = None;
        }
        still
    }

    /// Drop the offer without keeping the word, for a writer who did not answer it. A later
    /// check may suggest the same change again.
    pub fn withdraw(&mut self) {
        self.offer = None;
    }

    /// Keep the offered word as typed. Later checks leave this occurrence alone.
    pub fn keep(&mut self) -> bool {
        let Some(offer) = self.offer.take() else {
            return false;
        };
        self.kept.push(Kept {
            occurrence: Occurrence {
                range: offer.range,
                word: offer.original,
            },
            replacement: offer.replacement,
        });
        true
    }

    /// Restore the word the last acceptance replaced, while that replacement is unchanged.
    /// The restored word counts as kept. Returns the new text for the field.
    pub fn undo(&mut self) -> Option<String> {
        self.undoable()?;
        let accepted = self.accepted.take()?;
        let next = self.replaced(&accepted.written.range, &accepted.original)?;
        let restored = Occurrence {
            range: accepted.written.range.start
                ..accepted.written.range.start + accepted.original.len(),
            word: accepted.original,
        };
        let turned_down = accepted.written.word;
        self.checked
            .retain(|checked| checked.range != restored.range);
        self.checked.push(restored.clone());
        self.kept.push(Kept {
            occurrence: restored,
            replacement: turned_down,
        });
        Some(next)
    }

    /// Follow a full check's fix after it was applied to the current text. Each fixed range
    /// moves the tracked words on its own, so a kept word between two fixes stays kept.
    pub fn follow_fix(&mut self, fix: &TextFix) {
        self.follow(fix.undo.original_corrections(), &fix.text);
    }

    /// Follow the Undo of a full check's fix after it restored the text.
    pub fn follow_undo(&mut self, undo: &crate::TextUndo) {
        if let Ok(restored) = undo.apply(&self.text) {
            self.follow(undo.inverse().to_vec(), &restored);
        }
    }

    /// Apply non-overlapping `corrections` of the current text one at a time, last first,
    /// so earlier offsets stay valid. Falls back to one edit if the result differs.
    fn follow(&mut self, mut corrections: Vec<Correction>, expected: &str) {
        corrections.sort_by_key(|correction| correction.range.start);
        for correction in corrections.iter().rev() {
            if self
                .replaced(&correction.range, &correction.replacement)
                .is_none()
            {
                break;
            }
        }
        self.edit(expected);
    }

    /// Replace `range` with `replacement` as one known change and return the new text.
    fn replaced(&mut self, range: &Range<usize>, replacement: &str) -> Option<String> {
        let mut next = self.text.clone();
        next.get(range.clone())?;
        next.replace_range(range.clone(), replacement);
        let change = Change {
            start: range.start,
            old_end: range.end,
            new_end: range.start + replacement.len(),
        };
        self.record(&next, change);
        Some(next)
    }

    /// Drop the changes a full check proposes for kept words. `fix` must come from a check
    /// of the current text.
    pub fn without_kept(&self, fix: TextFix) -> Result<Option<TextFix>, SurfaceError> {
        if self.kept.is_empty() {
            return Ok(Some(fix));
        }
        let corrections = fix
            .undo
            .original_corrections()
            .into_iter()
            .filter(|correction| !self.is_kept(&correction.range, &correction.replacement))
            .collect();
        apply_corrections_to_text(&self.text, corrections)
    }

    /// Whether the writer turned down exactly this edit at this occurrence.
    fn is_kept(&self, range: &Range<usize>, replacement: &str) -> bool {
        self.kept.iter().any(|kept| {
            kept.occurrence.range == *range
                && kept.replacement == replacement
                && is_whole(&self.text, &kept.occurrence)
        })
    }
}

/// One contiguous change: bytes `start..old_end` of the old text became `start..new_end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    start: usize,
    old_end: usize,
    new_end: usize,
}

fn change_between(old: &str, new: &str) -> Change {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    Change {
        start: prefix,
        old_end: old.len() - suffix,
        new_end: new.len() - suffix,
    }
}

/// The change from `old` to `new` that ends at `caret`, when the texts allow one.
fn change_at(old: &str, new: &str, caret: usize) -> Option<Change> {
    let tail = new.get(caret..)?;
    if !old.ends_with(tail) {
        return None;
    }
    let old_end = old.len() - tail.len();
    let limit = caret.min(old_end);
    let start: usize = old[..old_end]
        .chars()
        .zip(new[..caret].chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>()
        .min(limit);
    (old.is_char_boundary(start) && new.is_char_boundary(start)).then_some(Change {
        start,
        old_end,
        new_end: caret,
    })
}

/// The whitespace-separated run of text around `range`.
fn token_around(text: &str, range: &Range<usize>) -> Occurrence {
    let start = text[..range.start]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let end = text[range.end..]
        .find(char::is_whitespace)
        .map_or(text.len(), |offset| range.end + offset);
    Occurrence {
        range: start..end,
        word: text[start..end].to_owned(),
    }
}

/// Whether `token` still sits in `text` as the same whitespace-separated run.
fn is_token(text: &str, token: &Occurrence) -> bool {
    text.get(token.range.clone()) == Some(token.word.as_str())
        && !text[..token.range.start]
            .chars()
            .next_back()
            .is_some_and(|ch| !ch.is_whitespace())
        && !text[token.range.end..]
            .chars()
            .next()
            .is_some_and(|ch| !ch.is_whitespace())
}

/// Move `range` through `change`, or `None` when the change touches it.
fn shift(range: &Range<usize>, change: &Change) -> Option<Range<usize>> {
    if change.old_end <= range.start {
        let start = range.start - change.old_end + change.new_end;
        Some(start..start + range.len())
    } else if change.start >= range.end {
        Some(range.clone())
    } else {
        None
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '\'' | '’' | '_') || is_mark(ch)
}

fn is_mark(ch: char) -> bool {
    matches!(ch as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

fn is_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '.' | ',' | '!' | '?' | ';' | ':' | ')' | '"' | '\u{201D}'
        )
}

/// Whether `occurrence` still sits in `text` as a whole word. Like the spelling engine,
/// quotes, apostrophes and digits next to the letters end the word, so `'teh'` and
/// `2teh` hold the word `teh`; another letter right beside it does not.
fn is_whole(text: &str, occurrence: &Occurrence) -> bool {
    let letter = |ch: char| ch.is_alphabetic() || is_mark(ch);
    text.get(occurrence.range.clone()) == Some(occurrence.word.as_str())
        && !text[..occurrence.range.start]
            .chars()
            .next_back()
            .is_some_and(letter)
        && !text[occurrence.range.end..]
            .chars()
            .next()
            .is_some_and(letter)
}

/// The word an insertion just finished: the insertion ends in a space or punctuation that
/// directly follows a word. The word is the run of word characters next to the boundary,
/// so `teh,dog ` finishes only `dog`.
fn finished_word(text: &str, change: &Change) -> Option<Range<usize>> {
    if change.new_end <= change.start || change.old_end != change.start {
        return None;
    }
    let inserted = &text[change.start..change.new_end];
    let boundary_at = inserted
        .char_indices()
        .rev()
        .find(|(_, ch)| is_boundary(*ch))?
        .0;
    // Only the boundary the writer just typed counts, so a paste that ends in a word does
    // not ask for the word before its last space.
    if !inserted[boundary_at..].chars().all(is_boundary) {
        return None;
    }
    let before = &text[..change.start + boundary_at];
    // Closing punctuation and quotes after the word are not part of it: `"teh" ` and
    // `teh).` both finish `teh`.
    let end = before
        .trim_end_matches(|ch: char| !ch.is_whitespace() && !is_word_char(ch))
        .len();
    let before = &before[..end];
    if !before.chars().next_back().is_some_and(is_word_char) {
        return None;
    }
    let start = before
        .char_indices()
        .rev()
        .find(|(_, ch)| !is_word_char(*ch))
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    // The spelling engine's word: letters, with apostrophes only between them. Quotes and
    // digits around it are not part of it, so `'teh'` and `2teh` finish `teh`, the same
    // span that Keep, Undo and repeat suppression track.
    let letter = |ch: char| ch.is_alphabetic() || is_mark(ch);
    let run = &text[start..end];
    let lead = run.find(letter)?;
    let tail =
        run.len() - run.rfind(letter)? - run[run.rfind(letter)?..].chars().next()?.len_utf8();
    Some(start + lead..end - tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the local spelling engine: fixes the listed words wherever they are.
    fn spell(text: &str) -> Result<Vec<Correction>, SurfaceError> {
        let mut out = Vec::new();
        for (bad, good) in [("teh", "the"), ("runing", "running"), ("cafe", "café")] {
            for (start, _) in text.match_indices(bad) {
                let range = start..start + bad.len();
                let occurrence = Occurrence {
                    range: range.clone(),
                    word: bad.into(),
                };
                if is_whole(text, &occurrence) {
                    out.push(Correction::new(range, good));
                }
            }
        }
        out.sort_by_key(|c| c.range.start);
        Ok(out)
    }

    /// Type `typed` one character at a time, answering each request at once.
    fn type_text(live: &mut LiveSpelling, typed: &str) -> Vec<LiveRequest> {
        let mut requests = Vec::new();
        for ch in typed.chars() {
            let next = format!("{}{ch}", live.text());
            if let Some(request) = live.edit(&next) {
                live.answer(&request, spell(&request.text));
                requests.push(request);
            }
        }
        requests
    }

    fn offered(live: &LiveSpelling) -> Option<(&str, &str)> {
        live.offer()
            .map(|offer| (offer.original.as_str(), offer.replacement.as_str()))
    }

    #[test]
    fn a_misspelled_word_is_offered_only_after_a_boundary() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Keep teh");
        assert_eq!(offered(&live), None, "the word is not finished yet");
        type_text(&mut live, " ");
        assert_eq!(offered(&live), Some(("teh", "the")));
        assert_eq!(
            live.text(),
            "Keep teh ",
            "nothing changes until the writer accepts"
        );
    }

    #[test]
    fn clean_text_gets_no_offer() {
        let mut live = LiveSpelling::new("");
        let requests = type_text(&mut live, "Keep the dog running today.");
        assert_eq!(requests.len(), 5);
        assert_eq!(offered(&live), None);
    }

    #[test]
    fn accepting_writes_the_fix_and_undo_restores_and_keeps_the_original() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Keep teh ");
        assert_eq!(live.accept().as_deref(), Some("Keep the "));
        assert_eq!(live.undoable(), Some(("teh", "the")));
        // Undo still works after continued typing that leaves the fix alone.
        type_text(&mut live, "dog ");
        assert_eq!(live.undo().as_deref(), Some("Keep teh dog "));
        assert_eq!(live.undoable(), None);
        // The restored word is kept: retyping the boundary after it asks for nothing.
        let fix = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(live.without_kept(fix).unwrap(), None);
    }

    #[test]
    fn undo_is_refused_once_the_fixed_word_changed() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Keep teh ");
        live.accept();
        live.edit("Keep then ");
        assert_eq!(live.undoable(), None);
        assert_eq!(live.undo(), None);
        assert_eq!(live.text(), "Keep then ");
    }

    #[test]
    fn keeping_survives_continued_typing_and_the_paused_check() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Keep teh ");
        assert!(live.keep());
        assert_eq!(offered(&live), None);
        type_text(&mut live, "dog runing ");
        assert_eq!(offered(&live), Some(("runing", "running")));
        // The paused check still fixes the other word but leaves the kept one.
        let fix = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        let fix = live.without_kept(fix).unwrap().unwrap();
        assert_eq!(fix.text, "Keep teh dog running ");
        assert_eq!(fix.changes.len(), 1);
    }

    #[test]
    fn the_same_word_elsewhere_is_still_offered() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.keep();
        type_text(&mut live, "dog ate teh ");
        let offer = live.offer().unwrap();
        assert_eq!(offer.range, 12..15);
        assert_eq!(live.accept().as_deref(), Some("teh dog ate the "));
    }

    #[test]
    fn an_unchanged_occurrence_is_not_checked_again() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.keep();
        // Delete the space and type it again: the word itself did not change.
        assert_eq!(live.edit("teh"), None);
        assert_eq!(live.edit("teh "), None);
        // Changing the word ends the occurrence, so the new word is checked.
        live.edit("teh");
        live.edit("tehs");
        live.edit("teh");
        let request = live.edit("teh ").expect("a retyped word is checked again");
        live.answer(&request, spell(&request.text));
        assert_eq!(offered(&live), Some(("teh", "the")));
    }

    #[test]
    fn a_kept_word_between_two_fixed_words_stays_kept() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "runing teh ");
        live.keep();
        type_text(&mut live, "dog runing");
        live.edit("teh runing teh dog runing");
        // The paused check fixes both "runing" and the new "teh", around the kept word.
        let fix = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        let fix = live.without_kept(fix).unwrap().unwrap();
        assert_eq!(fix.text, "the running teh dog running");
        live.follow_fix(&fix);
        assert_eq!(live.text(), fix.text);
        let again = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(live.without_kept(again).unwrap(), None, "no repeat request");
        // Undoing the fix keeps the kept word too.
        live.follow_undo(&fix.undo);
        assert_eq!(live.text(), "teh runing teh dog runing");
        let fix = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            live.without_kept(fix).unwrap().unwrap().text,
            "the running teh dog running"
        );
    }

    #[test]
    fn edits_before_a_kept_word_move_it() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.keep();
        live.edit("Oh teh ");
        let fix = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(live.without_kept(fix).unwrap(), None);
    }

    #[test]
    fn a_late_result_is_dropped() {
        let mut live = LiveSpelling::new("");
        let request = live.edit("teh ").unwrap();
        live.edit("teh d");
        assert_eq!(live.answer(&request, spell(&request.text)), None);
        assert_eq!(offered(&live), None);
        // A result that arrives after focus left is dropped too.
        let request = live.edit("teh d teh ").unwrap();
        live.set_focused(false);
        assert_eq!(live.answer(&request, spell(&request.text)), None);
    }

    #[test]
    fn continued_typing_keeps_the_offer_attached_to_its_word() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Keep teh dog");
        assert_eq!(offered(&live), Some(("teh", "the")));
        assert_eq!(live.accept().as_deref(), Some("Keep the dog"));
        // Editing the offered word itself withdraws the offer.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Keep teh ");
        live.edit("Keep te ");
        assert_eq!(offered(&live), None);
    }

    #[test]
    fn unicode_before_the_word_keeps_offsets_in_bytes() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Naïve 🙂 cafe ");
        let offer = live.offer().unwrap().clone();
        assert_eq!(&live.text()[offer.range.clone()], "cafe");
        assert_eq!(live.accept().as_deref(), Some("Naïve 🙂 café "));
        assert_eq!(live.undo().as_deref(), Some("Naïve 🙂 cafe "));
    }

    #[test]
    fn only_the_finished_word_is_offered() {
        let mut live = LiveSpelling::new("teh dog");
        // An unrelated earlier mistake is left to the paused check.
        let request = live.edit("teh dog ").unwrap();
        assert_eq!(&request.text[request.word.clone()], "dog");
        assert_eq!(live.answer(&request, spell(&request.text)), None);
        // Punctuation finishes a word, and is not part of it.
        let request = live.edit("teh dog runing.").unwrap();
        assert_eq!(&request.text[request.word.clone()], "runing");
    }

    #[test]
    fn a_stale_offer_is_withdrawn_when_its_token_changes() {
        // Appending to the token can make it Protected text, such as a domain.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "I sent teh.");
        assert_eq!(offered(&live), Some(("teh", "the")));
        live.edit("I sent teh.com");
        assert_eq!(offered(&live), None);
        assert_eq!(live.accept(), None);
        assert_eq!(live.text(), "I sent teh.com");
        // Joining the word to the next one withdraws it too.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.edit("teh");
        live.edit("tehx");
        assert_eq!(offered(&live), None);
        // Typing on after the space keeps it.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh dog");
        assert_eq!(offered(&live), Some(("teh", "the")));
    }

    #[test]
    fn typing_the_same_word_before_a_kept_one_keeps_both() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.keep();
        // The writer moves to the start and types "teh " there.
        let mut caret = 0;
        for ch in "teh ".chars() {
            let mut next = live.text().to_owned();
            next.insert(caret, ch);
            caret += ch.len_utf8();
            if let Some(request) = live.edit_at(&next, caret) {
                assert_eq!(request.word, 0..3);
                live.answer(&request, spell(&request.text));
            }
        }
        assert_eq!(live.text(), "teh teh ");
        assert_eq!(live.offer().map(|offer| offer.range.clone()), Some(0..3));
        live.keep();
        let fix = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(live.without_kept(fix).unwrap(), None);
    }

    #[test]
    fn finishing_a_clean_word_after_punctuation_does_not_reoffer_the_earlier_one() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "I sent teh,");
        assert_eq!(offered(&live), Some(("teh", "the")));
        live.set_focused(false);
        live.set_focused(true);
        let requests = type_text(&mut live, "dog ");
        assert_eq!(requests.len(), 1);
        assert_eq!(&requests[0].text[requests[0].word.clone()], "dog");
        assert_eq!(offered(&live), None);
    }

    #[test]
    fn a_later_offer_keeps_the_last_fix_undoable() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.accept();
        type_text(&mut live, "runing ");
        assert_eq!(offered(&live), Some(("runing", "running")));
        assert_eq!(live.undoable(), Some(("teh", "the")));
        live.keep();
        assert_eq!(live.undo().as_deref(), Some("teh runing "));
    }

    #[test]
    fn a_result_from_before_a_reset_is_dropped() {
        let mut live = LiveSpelling::new("");
        let old = live.edit("teh ").unwrap();
        live.reset("");
        let fresh = live.edit("teh ").unwrap();
        assert_ne!(old, fresh);
        assert_eq!(live.answer(&old, spell(&old.text)), None);
        assert!(live.answer(&fresh, spell(&fresh.text)).is_some());
    }

    #[test]
    fn withdrawing_does_not_keep_the_word() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.withdraw();
        assert_eq!(offered(&live), None);
        let fix = apply_corrections_to_text(live.text(), spell(live.text()).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(live.without_kept(fix).unwrap().unwrap().text, "the ");
    }

    #[test]
    fn accept_needs_a_fresh_check_to_propose_the_same_edit() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Type `teh ");
        assert_eq!(offered(&live), Some(("teh", "the")));
        // Closing the code span later makes the word Protected text: the check stops
        // proposing it, so the offer is withdrawn instead of accepted.
        type_text(&mut live, "words`");
        assert!(
            offered(&live).is_some(),
            "the token around the word is unchanged"
        );
        assert!(!live.confirm(Ok(Vec::new())));
        assert_eq!(offered(&live), None);
        assert_eq!(live.accept(), None);
        // A fresh check that still proposes it confirms the offer.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        assert!(live.confirm(spell(live.text())));
        assert_eq!(live.accept().as_deref(), Some("the "));
    }

    #[test]
    fn undo_is_refused_once_the_token_around_the_fix_changed() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh.");
        assert_eq!(live.accept().as_deref(), Some("the."));
        live.edit("the.com");
        assert_eq!(live.undoable(), None);
        assert_eq!(live.undo(), None);
        assert_eq!(live.text(), "the.com");
    }

    #[test]
    fn accept_and_undo_respect_the_current_protected_context() {
        // A code span closed after the offer protects the word, even if a stale result
        // still proposes the edit.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Type `teh ");
        type_text(&mut live, "words`");
        assert!(live.offer().is_some());
        assert_eq!(live.accept(), None);
        assert_eq!(live.text(), "Type `teh words`");
        // A Dictionary word added after the offer is protected too.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.set_dictionary(["Teh".to_owned()]);
        assert_eq!(live.accept(), None);
        // Undo refuses once the accepted word sits in a literal.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "Type `teh ");
        assert_eq!(live.accept().as_deref(), Some("Type `the "));
        live.edit("Type `the`");
        assert_eq!(live.undoable(), None);
        assert_eq!(live.undo(), None);
        // A safe Accept and Undo still work.
        let mut live = LiveSpelling::new("");
        live.set_dictionary(["gram".to_owned()]);
        type_text(&mut live, "gram teh ");
        assert_eq!(live.accept().as_deref(), Some("gram the "));
        assert_eq!(live.undo().as_deref(), Some("gram teh "));
    }

    #[test]
    fn undo_is_advertised_only_when_it_can_run() {
        // A Dictionary word added after Accept would make the restored word Protected text.
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.accept();
        assert_eq!(live.undoable(), Some(("teh", "the")));
        live.set_dictionary(["teh".to_owned()]);
        assert_eq!(live.undoable(), None, "undoable must agree with undo");
        assert_eq!(live.undo(), None);
        assert_eq!(live.text(), "the ");
        // Removing it again makes Undo available, in one step.
        live.set_dictionary(Vec::new());
        assert_eq!(live.undoable(), Some(("teh", "the")));
        assert_eq!(live.undo().as_deref(), Some("teh "));
        assert_eq!(live.undoable(), None);
    }

    /// Like `spell`, but treats quotes and digits as word edges, as the real engine does.
    fn spell_quoted(text: &str) -> Result<Vec<Correction>, SurfaceError> {
        let mut out = Vec::new();
        for (start, _) in text.match_indices("teh") {
            let end = start + 3;
            let edge = |ch: Option<char>| !ch.is_some_and(char::is_alphabetic);
            if edge(text[..start].chars().next_back()) && edge(text[end..].chars().next()) {
                out.push(Correction::new(start..end, "the"));
            }
        }
        Ok(out)
    }

    #[test]
    fn quoted_and_digit_joined_words_can_be_undone_and_kept() {
        for (typed, fixed) in [
            ("Keep 'teh' ", "Keep 'the' "),
            ("Keep \u{2018}teh\u{2019} ", "Keep \u{2018}the\u{2019} "),
            ("Keep \"teh\" ", "Keep \"the\" "),
            ("Keep 2teh ", "Keep 2the "),
            ("Keep teh ", "Keep the "),
        ] {
            // Accept, then Undo in one step.
            let mut live = LiveSpelling::new("");
            for ch in typed.chars() {
                let next = format!("{}{ch}", live.text());
                if let Some(request) = live.edit(&next) {
                    live.answer(&request, spell_quoted(&request.text));
                }
            }
            assert!(live.offer().is_some(), "{typed}");
            assert_eq!(live.accept().as_deref(), Some(fixed), "{typed}");
            assert_eq!(live.undoable(), Some(("teh", "the")), "{typed}");
            assert_eq!(live.undo().as_deref(), Some(typed), "{typed}");
            // Keep: the full check does not propose the same edit again.
            let mut live = LiveSpelling::new("");
            for ch in typed.chars() {
                let next = format!("{}{ch}", live.text());
                if let Some(request) = live.edit(&next) {
                    live.answer(&request, spell_quoted(&request.text));
                }
            }
            assert!(live.keep(), "{typed}");
            let fix = apply_corrections_to_text(live.text(), spell_quoted(live.text()).unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(live.without_kept(fix).unwrap(), None, "{typed}");
        }
    }

    #[test]
    fn undo_of_an_earlier_fix_leaves_a_later_offer_in_place() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.accept();
        type_text(&mut live, "runing ");
        assert_eq!(live.undo().as_deref(), Some("teh runing "));
        assert_eq!(offered(&live), Some(("runing", "running")));
        assert_eq!(live.accept().as_deref(), Some("teh running "));
    }

    /// Type `typed` at the end, answering with the engine-like stand-in; returns requests.
    fn type_quoted(live: &mut LiveSpelling, typed: &str) -> usize {
        let mut asked = 0;
        for ch in typed.chars() {
            let next = format!("{}{ch}", live.text());
            if let Some(request) = live.edit(&next) {
                asked += 1;
                live.answer(&request, spell_quoted(&request.text));
            }
        }
        asked
    }

    #[test]
    fn a_prefix_before_a_checked_word_does_not_ask_again() {
        let mut live = LiveSpelling::new("");
        assert_eq!(type_quoted(&mut live, "Keep teh "), 2);
        // The paused check replaced the offer; the writer then adds a digit before the word.
        live.withdraw();
        assert_eq!(live.edit_at("Keep 2teh ", 6), None);
        assert_eq!(
            type_quoted(&mut live, " "),
            0,
            "the occurrence did not change"
        );
        assert_eq!(live.offer(), None);
        // A genuinely new word is still checked.
        assert_eq!(type_quoted(&mut live, "teh "), 1);
        assert!(live.offer().is_some());
    }

    #[test]
    fn retyping_the_space_after_accept_and_undo_does_not_ask_again() {
        for typed in [
            "Keep 'teh' ",
            "Keep \u{2018}teh\u{2019} ",
            "Keep 2teh ",
            "Keep teh ",
        ] {
            let mut live = LiveSpelling::new("");
            type_quoted(&mut live, typed);
            live.accept();
            let restored = live.undo().unwrap();
            assert_eq!(restored, typed);
            let trimmed = &restored[..restored.len() - 1];
            assert_eq!(live.edit(trimmed), None, "{typed}");
            assert_eq!(type_quoted(&mut live, " "), 0, "{typed}");
            assert_eq!(live.offer(), None, "{typed}");
        }
    }

    #[test]
    fn the_word_span_matches_the_engine() {
        let mut live = LiveSpelling::new("");
        let request = live.edit("Keep 'teh' ").unwrap();
        assert_eq!(&request.text[request.word.clone()], "teh");
        let request = live.edit("Keep 'teh' 2runing ").unwrap();
        assert_eq!(&request.text[request.word.clone()], "runing");
        // An apostrophe inside a word stays part of it.
        let request = live.edit("Keep 'teh' 2runing don't ").unwrap();
        assert_eq!(&request.text[request.word.clone()], "don't");
        // A closing double quote finishes the word without a space.
        let request = live.edit("Keep 'teh' 2runing don't \"teh\"").unwrap();
        assert_eq!(&request.text[request.word.clone()], "teh");
    }

    #[test]
    fn keep_turns_down_only_the_exact_edit() {
        let mut live = LiveSpelling::new("");
        type_text(&mut live, "teh ");
        live.keep();
        // A different replacement for the same word, or a wider edit, still comes through.
        let other = apply_corrections_to_text(live.text(), vec![Correction::new(0..3, "ten")])
            .unwrap()
            .unwrap();
        assert_eq!(live.without_kept(other).unwrap().unwrap().text, "ten ");
        let wider = apply_corrections_to_text(live.text(), vec![Correction::new(0..4, "The")])
            .unwrap()
            .unwrap();
        assert_eq!(live.without_kept(wider).unwrap().unwrap().text, "The");
    }

    #[test]
    fn a_paste_that_ends_in_a_word_asks_for_nothing() {
        let mut live = LiveSpelling::new("");
        assert_eq!(live.edit("teh dog"), None);
        assert_eq!(live.edit(""), None);
    }
}
