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

use std::ops::Range;

use crate::{Correction, SurfaceError, TextFix, apply_corrections_to_text};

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
}

/// Live spelling state for one text field. See the module docs.
#[derive(Clone, Debug, Default)]
pub struct LiveSpelling {
    text: String,
    revision: u64,
    focused: bool,
    offer: Option<LiveOffer>,
    accepted: Option<Accepted>,
    /// Occurrences the writer kept as typed. No check suggests a change to them.
    kept: Vec<Occurrence>,
    /// Occurrences already checked live. An unchanged one is not checked again.
    checked: Vec<Occurrence>,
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

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn offer(&self) -> Option<&LiveOffer> {
        self.offer.as_ref()
    }

    /// The last accepted suggestion, as `(original, replacement)`, while Undo can restore it.
    pub fn undoable(&self) -> Option<(&str, &str)> {
        self.accepted
            .as_ref()
            .filter(|accepted| is_whole(&self.text, &accepted.written))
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
        self.kept = self.kept.iter().filter_map(follow).collect();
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
            (real && !self.is_kept(&range)).then(|| LiveOffer {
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
            written,
            original: offer.original,
        });
        Some(next)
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
        self.kept.push(Occurrence {
            range: offer.range,
            word: offer.original,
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
        self.offer = None;
        self.checked
            .retain(|checked| checked.range != restored.range);
        self.checked.push(restored.clone());
        self.kept.push(restored);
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
            .filter(|correction| !self.is_kept(&correction.range))
            .collect();
        apply_corrections_to_text(&self.text, corrections)
    }

    fn is_kept(&self, range: &Range<usize>) -> bool {
        self.kept.iter().any(|kept| {
            is_whole(&self.text, kept)
                && kept.range.start < range.end.max(range.start + 1)
                && range.start < kept.range.end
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
    ch.is_whitespace() || matches!(ch, '.' | ',' | '!' | '?' | ';' | ':' | ')')
}

/// Whether `occurrence` still sits in `text` as a whole word.
fn is_whole(text: &str, occurrence: &Occurrence) -> bool {
    text.get(occurrence.range.clone()) == Some(occurrence.word.as_str())
        && !text[..occurrence.range.start]
            .chars()
            .next_back()
            .is_some_and(is_word_char)
        && !text[occurrence.range.end..]
            .chars()
            .next()
            .is_some_and(is_word_char)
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
    let end = before
        .trim_end_matches(|ch: char| is_boundary(ch) && !ch.is_whitespace())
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
    Some(start..end)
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
    fn a_paste_that_ends_in_a_word_asks_for_nothing() {
        let mut live = LiveSpelling::new("");
        assert_eq!(live.edit("teh dog"), None);
        assert_eq!(live.edit(""), None);
    }
}
