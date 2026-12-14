//! Checks a passage with an LLM one sentence at a time.
//!
//! [`Passage`] says what to send and turns each answer into Corrections. It sends nothing itself,
//! so the caller decides which model answers and whether an answer comes from a cache.

use std::{collections::HashSet, ops::Range, sync::Arc};

use super::{diff_llm_corrections, sentences::sentences};
use crate::{Correction, CorrectionError, protected::ProtectedText};

/// A longer previous sentence is not sent as context: it would cost more than it helps.
const MAX_CONTEXT_BYTES: usize = 600;

/// One request to the model: a sentence, after the sentence before it.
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
/// Each request carries the sentence before it, with its Corrections in place. Alone, a sentence
/// such as `I buy some bread` looks right even when the one before it says `yesterday`. That
/// sentence is already corrected, so the model only has to copy it.
pub struct Passage {
    text: String,
    dictionary: Arc<HashSet<String>>,
    sentences: std::vec::IntoIter<Range<usize>>,
    /// The last sentence, as it reads with its Corrections, and where it was.
    previous: Option<(Range<usize>, String)>,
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
            previous: None,
        }
    }

    /// What to send next, or `None` when every sentence was asked about.
    pub fn next_request(&mut self) -> Option<SentenceRequest> {
        let range = self.sentences.next()?;
        let mut input = String::new();
        if let Some((before, corrected)) = self.previous.take()
            && corrected.len() <= MAX_CONTEXT_BYTES
        {
            input.push_str(&corrected);
            input.push_str(&self.text[before.end..range.start]);
        }
        let sentence_at = input.len();
        input.push_str(&self.text[range.clone()]);
        // Until an answer says otherwise, the next sentence follows this one as written.
        self.previous = Some((range.clone(), self.text[range.clone()].to_owned()));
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
        self.previous = Some((range.clone(), corrected));
        Ok(edits)
    }
}
