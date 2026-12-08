//! Spike-only veto for single-word edits already accepted by the Fast pipeline.

use std::path::Path;

use futures::lock::Mutex;
use ort::{
    logging::LogLevel,
    session::{RunOptions, Session},
    value::Tensor,
};
use tokenizers::Tokenizer;

use super::proofbird::{require_telemetry_opt_out, runtime_environment};
use crate::{Correction, CorrectionError};

const WINDOW: usize = 32;
const VOCAB: usize = 48_128;
const BOS: i64 = 0;
const PAD: i64 = 2;
const VETO_MARGIN: f32 = 3.0;

pub struct TypingLm {
    tokenizer: Tokenizer,
    session: Mutex<Session>,
}

impl TypingLm {
    pub fn load(folder: &Path, runtime: &Path, threads: usize) -> Result<Self, CorrectionError> {
        require_telemetry_opt_out(std::env::var_os("ORT_DISABLE_TELEMETRY").as_deref())?;
        let tokenizer = Tokenizer::from_file(folder.join("tokenizer.json"))
            .map_err(|_| CorrectionError::Unavailable)?;
        let environment = runtime_environment(runtime)?;
        let session = Session::builder(&environment)
            .map_err(|_| CorrectionError::Unavailable)?
            .with_intra_threads(threads.max(2))
            .map_err(|_| CorrectionError::Unavailable)?
            .with_inter_threads(1)
            .map_err(|_| CorrectionError::Unavailable)?
            .with_log_level(LogLevel::Error)
            .map_err(|_| CorrectionError::Unavailable)?
            .commit_from_file(folder.join("typing.onnx"))
            .map_err(|_| CorrectionError::Unavailable)?;
        Ok(Self {
            tokenizer,
            session: Mutex::new(session),
        })
    }

    pub async fn keeps(&self, text: &str, edit: &Correction) -> Result<bool, CorrectionError> {
        let Some((left, original, replacement, right)) = candidates(text, edit) else {
            return Ok(true);
        };
        let left = self.encode(left)?;
        let original = self.encode(&original)?;
        let replacement = self.encode(&replacement)?;
        let mut right = self.encode(right)?;
        right.truncate(4);
        let longest = original.len().max(replacement.len());
        let Some(room) = WINDOW.checked_sub(1 + longest + right.len()) else {
            return Ok(true);
        };
        if original.is_empty() || replacement.is_empty() {
            return Ok(true);
        }
        let left = &left[left.len().saturating_sub(room)..];
        let keep = self.score(left, &original, &right).await?;
        let change = self.score(left, &replacement, &right).await?;
        Ok(keep - change < VETO_MARGIN)
    }

    fn encode(&self, text: &str) -> Result<Vec<i64>, CorrectionError> {
        let tokens = self
            .tokenizer
            .encode(text, false)
            .map_err(|_| CorrectionError::InvalidOutput)?;
        tokens
            .get_ids()
            .iter()
            .map(|&id| {
                (id < VOCAB as u32)
                    .then_some(i64::from(id))
                    .ok_or(CorrectionError::InvalidOutput)
            })
            .collect()
    }

    async fn score(
        &self,
        left: &[i64],
        candidate: &[i64],
        right: &[i64],
    ) -> Result<f32, CorrectionError> {
        let mut ids = Vec::with_capacity(WINDOW);
        ids.push(BOS);
        ids.extend(left);
        ids.extend(candidate);
        ids.extend(right);
        let length = ids.len();
        let mask: Vec<i64> = (0..WINDOW).map(|pos| i64::from(pos < length)).collect();
        ids.resize(WINDOW, PAD);
        let inputs = ort::inputs![
            "input_ids" => Tensor::from_array(([1, WINDOW], ids.clone())).map_err(invalid)?,
            "attention_mask" => Tensor::from_array(([1, WINDOW], mask)).map_err(invalid)?,
        ];
        let options = RunOptions::new().map_err(invalid)?;
        let mut session = self.session.lock().await;
        let output = session
            .run_async(inputs, &options)
            .map_err(invalid)?
            .await
            .map_err(invalid)?;
        let (shape, logits) = output
            .get("logits")
            .ok_or(CorrectionError::InvalidOutput)?
            .try_extract_tensor::<f32>()
            .map_err(invalid)?;
        if **shape != [1, WINDOW as i64, VOCAB as i64] {
            return Err(CorrectionError::InvalidOutput);
        }

        let score = (1 + left.len()..length)
            .map(|pos| {
                let row = &logits[(pos - 1) * VOCAB..pos * VOCAB];
                let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let sum = row.iter().map(|logit| (logit - max).exp()).sum::<f32>();
                row[ids[pos] as usize] - max - sum.ln()
            })
            .sum::<f32>();
        score
            .is_finite()
            .then_some(score)
            .ok_or(CorrectionError::InvalidOutput)
    }
}

fn candidates<'a>(text: &'a str, edit: &Correction) -> Option<(&'a str, String, String, &'a str)> {
    let source = text.get(edit.range.clone())?;
    let replacement = &edit.replacement;
    let left = &text[..edit.range.start];
    let right = &text[edit.range.end..];
    if !word(source)
        || !word(replacement)
        || left.ends_with(word_char)
        || right.starts_with(word_char)
    {
        return None;
    }
    let cut = left.trim_end_matches(' ').len();
    let prefix = &left[cut..];
    Some((
        &left[left.ceil_char_boundary(cut.saturating_sub(256))..cut],
        format!("{prefix}{source}"),
        format!("{prefix}{replacement}"),
        &right[..right.floor_char_boundary(128.min(right.len()))],
    ))
}

fn word(word: &str) -> bool {
    word.starts_with(char::is_alphabetic)
        && word.ends_with(char::is_alphabetic)
        && word.chars().all(word_char)
}

fn word_char(char: char) -> bool {
    char.is_alphabetic() || matches!(char, '\'' | '’' | '-')
}

fn invalid(_: impl std::fmt::Debug) -> CorrectionError {
    CorrectionError::InvalidOutput
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_only_whole_word_substitutions_with_the_same_context() {
        let text = "Café was late.";
        let range = text.find("was").unwrap()..text.find(" late").unwrap();
        let edit = Correction::new(range.clone(), "were");
        assert_eq!(
            candidates(text, &edit),
            Some(("Café", " was".into(), " were".into(), " late."))
        );
        assert!(candidates(text, &Correction::new(range.clone(), "")).is_none());
        assert!(candidates(text, &Correction::new(range.clone(), "had been")).is_none());
        assert!(candidates(text, &Correction::new(range.start + 1..range.end, "re")).is_none());
    }
}
