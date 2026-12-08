mod decoder;
mod projection;

use std::{
    ffi::OsStr,
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex as BlockingMutex},
};

use futures::{StreamExt, TryStreamExt, lock::Mutex, stream};
use ort::{
    environment::Environment,
    logging::LogLevel,
    session::{RunOptions, Session},
    value::Tensor,
};
use regex::Regex;
use tokenizers::{Encoding, Tokenizer};

use crate::{Correction, CorrectionError, CorrectionStream, Corrector, text::TOKEN};
use decoder::Decoder;
use projection::Projection;

static RUNTIME: BlockingMutex<Option<(PathBuf, Environment)>> = BlockingMutex::new(None);

const MAX_POSITIONS: usize = 512;
const MAX_PASSES: usize = 5;
const MIN_ERROR_PROBABILITY: f32 = 0.7;
static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// Proofbird's CPU-only English tagger. One warm, cancellable ONNX session is
/// reused across requests. Use the pinned per-tensor int8 model.
pub struct Proofbird {
    decoder: Decoder,
    tokenizer: Tokenizer,
    session: Mutex<Session>,
}

impl Proofbird {
    /// Load assets prepared by `scripts/prepare-proofbird.py`.
    /// ONNX Runtime runs asynchronously, with at least two intra-op threads.
    /// The official runtime library reads `ORT_DISABLE_TELEMETRY` while it
    /// initializes, before the runtime API can opt out. Loading refuses to
    /// start unless the process environment sets it to `1`.
    pub fn load(
        model_dir: &Path,
        runtime_library: &Path,
        threads: usize,
    ) -> Result<Self, CorrectionError> {
        require_telemetry_opt_out(std::env::var_os("ORT_DISABLE_TELEMETRY").as_deref())?;
        let config = fs::read(model_dir.join("config.json")).map_err(unavailable)?;
        let verbs =
            fs::read_to_string(model_dir.join("verb-form-vocab.txt")).map_err(unavailable)?;
        let decoder = Decoder::load(&config, &verbs)?;
        let mut tokenizer =
            Tokenizer::from_file(model_dir.join("tokenizer.json")).map_err(unavailable)?;
        tokenizer.with_padding(None);
        tokenizer.with_truncation(None).map_err(unavailable)?;
        let environment = runtime_environment(runtime_library)?;
        let session = Session::builder(&environment)
            .map_err(unavailable)?
            .with_intra_threads(threads.max(2))
            .map_err(unavailable)?
            .with_log_level(LogLevel::Error)
            .map_err(unavailable)?
            .commit_from_file(model_dir.join("model.per-tensor.onnx"))
            .map_err(unavailable)?;

        Ok(Self {
            decoder,
            tokenizer,
            session: Mutex::new(session),
        })
    }

    async fn correct_sentence(
        &self,
        source: &str,
        mut sentence: Range<usize>,
    ) -> Result<Vec<Correction>, CorrectionError> {
        // Proofbird was benchmarked without trailing sentence punctuation.
        sentence.end = sentence.start + source[sentence.clone()].trim_end().len();
        if source[sentence.clone()].ends_with(['.', '!', '?']) {
            sentence.end -= 1;
        }

        let mut corrections = Vec::new();
        let mut pending = vec![sentence];
        while let Some(range) = pending.pop() {
            if let Some(edits) = self.correct_chunk(&source[range.clone()]).await? {
                corrections.extend(edits.into_iter().map(|mut edit| {
                    edit.range.start += range.start;
                    edit.range.end += range.start;
                    edit
                }));
            } else {
                // A long sentence can exceed the BERT window. Split it at a
                // token boundary and retain the original offsets on both sides.
                let tokens: Vec<_> = TOKEN.find_iter(&source[range.clone()]).collect();
                if tokens.len() > 1 {
                    let middle = range.start + tokens[tokens.len() / 2].start();
                    pending.push(middle..range.end);
                    pending.push(range.start..middle);
                }
            }
        }
        Ok(corrections)
    }

    async fn correct_chunk(
        &self,
        source: &str,
    ) -> Result<Option<Vec<Correction>>, CorrectionError> {
        let mut projection = Projection::new(source);
        for pass in 0..MAX_PASSES {
            let text = projection.text();
            let words: Vec<_> = TOKEN.find_iter(text).collect();
            if words.is_empty() {
                break;
            }
            let tokens = words.iter().map(|word| word.as_str()).collect::<Vec<_>>();
            let encoding = self.tokenizer.encode(tokens, true).map_err(invalid)?;
            if encoding.len() > MAX_POSITIONS {
                if pass == 0 {
                    return Ok(None);
                }
                break;
            }

            let tags = self.predict(&encoding, words.len()).await?;
            let edits = self.decoder.edits(text, &words, &tags);
            if edits.is_empty() {
                break;
            }
            for edit in edits.into_iter().rev() {
                projection.replace(edit);
            }
        }
        Ok(Some(projection.finish(source)))
    }

    async fn predict(
        &self,
        encoding: &Encoding,
        word_count: usize,
    ) -> Result<Vec<Option<usize>>, CorrectionError> {
        let len = encoding.len();
        let ids = encoding
            .get_ids()
            .iter()
            .map(|&id| i64::from(id))
            .collect::<Vec<_>>();
        let inputs = ort::inputs![
            "input_ids" => Tensor::from_array(([1, len], ids)).map_err(invalid)?,
            "attention_mask" => Tensor::from_array(([1, len], vec![1_i64; len])).map_err(invalid)?,
        ];
        let options = RunOptions::new().map_err(unavailable)?;
        let mut session = self.session.lock().await;
        let output = session
            .run_async(inputs, &options)
            .map_err(invalid)?
            .await
            .map_err(invalid)?;
        let (labels_shape, labels) = output
            .get("logits_labels")
            .ok_or(CorrectionError::InvalidOutput)?
            .try_extract_tensor::<f32>()
            .map_err(invalid)?;
        let (detection_shape, detection) = output
            .get("logits_d")
            .ok_or(CorrectionError::InvalidOutput)?
            .try_extract_tensor::<f32>()
            .map_err(invalid)?;
        let label_count = self.decoder.label_count();
        if **labels_shape != [1, len as i64, label_count as i64]
            || **detection_shape != [1, len as i64, 2]
        {
            return Err(CorrectionError::InvalidOutput);
        }

        // Slot zero is [CLS]. Every word reads only its first wordpiece.
        let mut positions = vec![None; word_count + 1];
        positions[0] = Some(0);
        for (index, word) in encoding.get_word_ids().iter().enumerate() {
            if let Some(word) = word {
                let position = positions
                    .get_mut(*word as usize + 1)
                    .ok_or(CorrectionError::InvalidOutput)?;
                position.get_or_insert(index);
            }
        }

        if !positions.iter().flatten().any(|&i| {
            let row = &detection[i * 2..][..2];
            probability(row, 1) >= MIN_ERROR_PROBABILITY
        }) {
            return Ok(vec![None; positions.len()]);
        }

        Ok(positions
            .into_iter()
            .map(|position| {
                let i = position?;
                let row = &labels[i * label_count..][..label_count];
                let (tag, _) = row
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(&a.0)))?;
                (probability(row, tag) >= MIN_ERROR_PROBABILITY).then_some(tag)
            })
            .collect())
    }
}

impl Corrector for Proofbird {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        // The stream does no inference until polled. Dropping it drops the
        // in-flight ORT future, which signals termination between kernels.
        Box::pin(
            stream::iter(sentences(text))
                .then(move |sentence| self.correct_sentence(text, sentence))
                .map_ok(|edits| stream::iter(edits.into_iter().map(Ok)))
                .try_flatten(),
        )
    }
}

pub(super) fn require_telemetry_opt_out(value: Option<&OsStr>) -> Result<(), CorrectionError> {
    (value == Some(OsStr::new("1")))
        .then_some(())
        .ok_or(CorrectionError::Unavailable)
}

pub(super) fn runtime_environment(library: &Path) -> Result<Environment, CorrectionError> {
    let path = library.canonicalize().map_err(unavailable)?;
    // ort permits one environment per process. Keep that environment alive so
    // sessions can be dropped and reloaded without reinitializing the runtime.
    let mut runtime = RUNTIME.lock().map_err(unavailable)?;
    if let Some((loaded, environment)) = &*runtime {
        return (loaded == &path)
            .then(|| environment.clone())
            .ok_or(CorrectionError::Unavailable);
    }
    let environment = ort::init_from(&path)
        .map_err(unavailable)?
        .with_telemetry(false)
        .build()
        .map_err(unavailable)?;
    *runtime = Some((path, environment.clone()));
    Ok(environment)
}

fn sentences(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for gap in WHITESPACE.find_iter(text) {
        let before = text.as_bytes()[..gap.start()].last();
        let after = text.as_bytes().get(gap.end());
        let sentence_break =
            matches!(before, Some(b'.' | b'!' | b'?')) && after.is_none_or(u8::is_ascii_uppercase);
        if sentence_break || gap.as_str().contains(['\n', '\r']) {
            ranges.push(start..gap.start());
            start = gap.end();
        }
    }
    ranges.push(start..text.len());
    ranges
}

fn probability(row: &[f32], tag: usize) -> f32 {
    let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum = row.iter().map(|logit| (logit - max).exp()).sum::<f32>();
    (row[tag] - max).exp() / sum
}

fn invalid(_: impl std::fmt::Debug) -> CorrectionError {
    CorrectionError::InvalidOutput
}

fn unavailable(_: impl std::fmt::Debug) -> CorrectionError {
    CorrectionError::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_requires_the_telemetry_opt_out() {
        assert!(require_telemetry_opt_out(Some(OsStr::new("1"))).is_ok());
        for value in [None, Some(OsStr::new("")), Some(OsStr::new("0"))] {
            assert!(matches!(
                require_telemetry_opt_out(value),
                Err(CorrectionError::Unavailable)
            ));
        }
    }
}
