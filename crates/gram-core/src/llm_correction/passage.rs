//! Checks a passage with an LLM one sentence at a time.
//!
//! [`Passage`] says what to send and turns each answer into Corrections. It sends nothing itself,
//! so the caller decides which model answers and whether an answer comes from a cache.

use std::{collections::HashSet, ops::Range, sync::Arc};

use super::{diff_llm_corrections, sentences::sentences};
use crate::{
    Correction, CorrectionError, platform::LINE_BREAKS, protected::ProtectedText,
    rewrite::INPUT_LIMIT,
};

/// How many sentences before this one are sent with it. With one, the model missed fixes in
/// the seeded corpus that it made with the whole passage. Two gave the same fixes.
const CONTEXT_SENTENCES: usize = 2;
/// Context longer than this is left out: it would cost more than it helps.
const MAX_CONTEXT_BYTES: usize = 600;

/// One request to the model: a sentence, after the sentences before it.
#[derive(Clone, PartialEq, Eq)]
pub struct SentenceRequest {
    /// What to send, with the Correction prompt and nothing else.
    pub input: String,
    /// Where the sentence starts in `input`. The text before it is only context.
    sentence_at: usize,
    /// Where the sentence is in the passage.
    range: Range<usize>,
}

/// A passage split into sentences, checked in order.
///
/// Each request carries the two sentences before it, with their Corrections in place. Alone, a
/// sentence such as `I buy some bread` looks right even when the one before it says `yesterday`.
/// Those sentences are already corrected, so the model only has to copy them.
pub struct Passage {
    text: String,
    dictionary: Arc<HashSet<String>>,
    sentences: std::vec::IntoIter<Range<usize>>,
    /// The sentences asked about so far, as they read with their Corrections, and where they are.
    previous: Vec<(Range<usize>, String)>,
}

impl Passage {
    pub fn new(text: String, dictionary: Arc<HashSet<String>>) -> Self {
        let protected = ProtectedText::new(&text, &dictionary);
        let mut pieces: Vec<Range<usize>> = Vec::new();
        for piece in sentences(&text) {
            match pieces.last_mut() {
                // Code, a link or bold text that runs on past the end of a sentence stays whole.
                Some(last) if protected.joins(&(last.end..piece.start)) => last.end = piece.end,
                _ => pieces.push(piece),
            }
        }
        // Nothing to correct in a rule, a row of dots or a number.
        pieces.retain(|piece| text[piece.clone()].chars().any(char::is_alphabetic));
        Self {
            text,
            dictionary,
            sentences: pieces.into_iter(),
            previous: Vec::new(),
        }
    }

    /// What to send next, or `None` when every sentence was asked about.
    pub fn next_request(&mut self) -> Option<SentenceRequest> {
        let range = self.sentences.next()?;
        // The reply normalizer restores CRLF throughout a CRLF request.
        // A synthetic LF beside a CRLF greeting would hide the next capital.
        let blank_line = if self.text.contains("\r\n") {
            "\r\n\r\n"
        } else {
            "\n\n"
        };
        // The nearest sentences that fit, each with the space that follows it in the passage.
        let mut context = Vec::new();
        let mut bytes = 0;
        for (before, corrected) in self.previous.iter().rev().take(CONTEXT_SENTENCES) {
            let gap = &self.text[before.end..context.last().map_or(range.start, |(at, _, _)| *at)];
            // Fast often copies lower case after a single line break. Give it
            // a blank line between sentences. Only context changes, so the
            // sentence and its byte range still refer to the original text.
            let gap = if gap.contains(LINE_BREAKS) && gap.trim().is_empty() {
                blank_line
            } else {
                gap
            };
            bytes += corrected.len() + gap.len();
            if bytes > MAX_CONTEXT_BYTES || bytes + range.len() > INPUT_LIMIT {
                break;
            }
            context.push((before.start, corrected.as_str(), gap));
        }
        let mut input = String::new();
        for (_, corrected, gap) in context.iter().rev() {
            input.push_str(corrected);
            input.push_str(gap);
        }
        let sentence_at = input.len();
        input.push_str(&self.text[range.clone()]);
        // Until an answer says otherwise, the next sentences follow this one as written.
        self.previous
            .push((range.clone(), self.text[range.clone()].to_owned()));
        Some(SentenceRequest {
            input,
            sentence_at,
            range,
        })
    }

    /// The Corrections for one sentence, against the whole passage. Together they are complete:
    /// nothing from a later sentence can change or join them.
    ///
    /// An error means that this sentence was not checked. The others can still be.
    pub fn answer(
        &mut self,
        request: &SentenceRequest,
        output: &str,
    ) -> Result<Vec<Correction>, CorrectionError> {
        let SentenceRequest {
            input,
            sentence_at,
            range,
        } = request;
        let mut edits = diff_llm_corrections(input, output, &self.dictionary)?;
        edits.retain(|edit| edit.range.start >= *sentence_at);
        if edits.is_empty() {
            return Ok(edits);
        }
        // Read the sentence in its passage and check it again. Protected text, a chat line or a
        // signature can begin in a sentence the model did not see.
        let mut passage = self.text.clone();
        for edit in edits.iter().rev() {
            let start = range.start + edit.range.start - sentence_at;
            let end = range.start + edit.range.end - sentence_at;
            passage.replace_range(start..end, &edit.replacement);
        }
        let edits = diff_llm_corrections(&self.text, &passage, &self.dictionary)?;
        if edits
            .iter()
            .any(|edit| edit.range.start < range.start || edit.range.end > range.end)
        {
            return Err(CorrectionError::InvalidOutput);
        }
        let mut corrected = self.text[range.clone()].to_owned();
        for edit in edits.iter().rev() {
            corrected.replace_range(
                edit.range.start - range.start..edit.range.end - range.start,
                &edit.replacement,
            );
        }
        if let Some(last) = self.previous.last_mut() {
            last.1 = corrected;
        }
        Ok(edits)
    }
}
