use std::{fmt, ops::Range};

use futures::stream::BoxStream;

/// An edit in UTF-8 byte offsets relative to the original input to the Corrector.
#[derive(Clone, PartialEq, Eq)]
pub struct Correction {
    pub range: Range<usize>,
    pub replacement: String,
}

impl Correction {
    pub fn new(range: Range<usize>, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }
}

impl fmt::Debug for Correction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Correction")
            .field("range", &self.range)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorrectionError {
    Unavailable,
    InvalidOutput,
    Timeout,
}

pub type CorrectionStream<'a> = BoxStream<'a, Result<Correction, CorrectionError>>;

/// Verify that `edits` are ordered, disjoint, and land on UTF-8 character boundaries in `text`.
pub(crate) fn validate_edits(text: &str, edits: &[Correction]) -> bool {
    let mut end = 0;
    for edit in edits {
        if edit.range.start < end || text.get(edit.range.clone()).is_none() {
            return false;
        }
        end = edit.range.end;
    }
    true
}

/// Drop no-op edits, sort by range, and verify that the remaining edits are disjoint
/// and valid UTF-8 ranges within `passage`.
pub(crate) fn normalize_edits(
    passage: &str,
    mut corrections: Vec<Correction>,
) -> Result<Vec<Correction>, CorrectionError> {
    corrections.retain(|edit| passage.get(edit.range.clone()) != Some(&edit.replacement));
    corrections.sort_by_key(|edit| (edit.range.start, edit.range.end));
    if !validate_edits(passage, &corrections) {
        return Err(CorrectionError::InvalidOutput);
    }
    Ok(corrections)
}

/// Produces independent Corrections against the original input. Dropping the
/// stream must cancel the work for that request.
pub trait Corrector: Send + Sync {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a>;
}
