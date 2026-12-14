//! Spike (#106): Hex's INT8 typing model as a scorer for candidate words.
//!
//! One pass over the text gives each word's score and an upper bound for each candidate.
//! Candidates that can still win then branch off the same text in a second pass, where
//! each branch reads only the words before it and its own words.

use std::{collections::HashMap, path::Path};

use futures::{FutureExt, future::BoxFuture, lock::Mutex};
use ort::{
    logging::LogLevel,
    session::{RunOptions, Session},
    value::Tensor,
};
use tokenizers::Tokenizer;

use super::{
    context::{ContextModel, Margins, Sides, Site},
    proofbird::{require_telemetry_opt_out, runtime_environment},
};
use crate::CorrectionError;

const BOS: i64 = 0;
/// Text tokens read at once. The model was trained with 256, and branches need room.
const WINDOW: usize = 200;
/// Tokens that a later window repeats from the one before it.
const OVERLAP: usize = 48;
/// Tokens after the word that count when both sides are read.
const RIGHT: usize = 4;
/// Most branch tokens per window. This bounds the time.
const BRANCH_TOKENS: usize = 96;

pub struct ContextTyping {
    tokenizer: Tokenizer,
    session: Mutex<Session>,
    /// How much of the second pass to spend on candidates, best fit to the left first. A
    /// candidate past the limit is not offered.
    pub branch_tokens: usize,
}

/// Where one site sits among the tokens of a window.
struct Place {
    site: usize,
    /// Index in the window's input of the site's first token, counting the start token.
    start: usize,
    end: usize,
    /// A space belongs to the word that follows it.
    space: bool,
}

struct Branch {
    place: usize,
    candidate: usize,
    /// The gain from the left context alone, after the candidate's cost.
    fit: f32,
    tokens: Vec<i64>,
}

/// One pass: token ids with their positions, and what each one may read.
#[derive(Default)]
struct Pass {
    ids: Vec<i64>,
    positions: Vec<i64>,
    /// Text before this index is visible, and so is everything from `branch` on.
    visible: Vec<(usize, usize)>,
    picks: Vec<(usize, i64)>,
}

impl Pass {
    fn over(ids: &[i64]) -> Self {
        Self {
            ids: ids.to_vec(),
            positions: (0..ids.len() as i64).collect(),
            visible: (0..ids.len()).map(|at| (at, at)).collect(),
            picks: Vec::new(),
        }
    }

    /// Asks for `ln P(token)` at the place after input `at`.
    fn pick(&mut self, at: usize, token: i64) -> usize {
        self.picks.push((at, token));
        self.picks.len() - 1
    }

    /// Adds a branch that replaces the text from `start` on. Returns the picks that score
    /// its tokens.
    fn branch(&mut self, start: usize, context: usize, tokens: &[i64]) -> Vec<usize> {
        let first = self.ids.len();
        let mut picks = Vec::new();
        let mut last = context - 1;
        for (offset, &token) in tokens.iter().enumerate() {
            picks.push(self.pick(last, token));
            // Nothing follows the last token, so it is only a target.
            if offset + 1 < tokens.len() {
                last = self.ids.len();
                self.ids.push(token);
                self.positions.push((context.min(start) + offset) as i64);
                self.visible.push((context, first));
            }
        }
        picks
    }
}

impl ContextTyping {
    /// Loads the folder that `scripts/prepare-context-typing.py` prepared.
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
            .commit_from_file(folder.join("typing-int8.onnx"))
            .map_err(|_| CorrectionError::Unavailable)?;
        Ok(Self {
            tokenizer,
            session: Mutex::new(session),
            branch_tokens: BRANCH_TOKENS,
        })
    }

    fn encode(&self, text: &str) -> Result<Vec<i64>, CorrectionError> {
        let tokens = self.tokenizer.encode(text, false).map_err(invalid)?;
        Ok(tokens.get_ids().iter().map(|&id| i64::from(id)).collect())
    }

    async fn run(&self, pass: &Pass) -> Result<Vec<f32>, CorrectionError> {
        let length = pass.ids.len();
        let mut mask = vec![-1e9f32; length * length];
        for (at, &(text, branch)) in pass.visible.iter().enumerate() {
            let row = &mut mask[at * length..(at + 1) * length];
            row[..text].fill(0.0);
            row[branch..=at].fill(0.0);
        }
        // Scores are worked out only at the places that a pick reads.
        let mut rows: Vec<i64> = Vec::new();
        let mut row_of = HashMap::new();
        let mut picks = Vec::with_capacity(pass.picks.len() * 2);
        for &(at, token) in &pass.picks {
            let row = *row_of.entry(at).or_insert_with(|| {
                rows.push(at as i64);
                rows.len() as i64 - 1
            });
            picks.extend([row, token]);
        }
        let (count, wanted) = (rows.len(), pass.picks.len());
        let inputs = ort::inputs![
            "input_ids" => Tensor::from_array(([1, length], pass.ids.clone())).map_err(invalid)?,
            "position_ids" => Tensor::from_array(([length], pass.positions.clone())).map_err(invalid)?,
            "mask" => Tensor::from_array(([length, length], mask)).map_err(invalid)?,
            "positions" => Tensor::from_array(([count], rows)).map_err(invalid)?,
            "picks" => Tensor::from_array(([wanted, 2], picks)).map_err(invalid)?,
        ];
        let options = RunOptions::new().map_err(invalid)?;
        let mut session = self.session.lock().await;
        let output = session
            .run_async(inputs, &options)
            .map_err(invalid)?
            .await
            .map_err(invalid)?;
        let (_, scores) = output
            .get("logprobs")
            .ok_or(CorrectionError::InvalidOutput)?
            .try_extract_tensor::<f32>()
            .map_err(invalid)?;
        (scores.len() == wanted && scores.iter().all(|score| score.is_finite()))
            .then(|| scores.to_vec())
            .ok_or(CorrectionError::InvalidOutput)
    }

    async fn score(
        &self,
        text: &str,
        sites: &[Site],
        sides: Sides,
        margins: &Margins,
    ) -> Result<Vec<Vec<f32>>, CorrectionError> {
        let mut gains: Vec<Vec<f32>> = sites
            .iter()
            .map(|site| vec![f32::NEG_INFINITY; site.candidates.len()])
            .collect();
        if sites.is_empty() {
            return Ok(gains);
        }
        let encoded = self.tokenizer.encode(text, false).map_err(invalid)?;
        let ids: Vec<i64> = encoded.get_ids().iter().map(|&id| i64::from(id)).collect();
        // Byte ranges without the space that a token may start with.
        let offsets: Vec<(usize, usize)> = encoded
            .get_offsets()
            .iter()
            .map(|&(start, end)| {
                let token = text.get(start..end).unwrap_or("");
                (
                    start + token.len() - token.trim_start_matches(' ').len(),
                    end,
                )
            })
            .collect();

        let mut next = 0;
        let mut from = 0;
        while next < sites.len() {
            let to = (from + WINDOW).min(ids.len());
            let mut places = Vec::new();
            while let Some(site) = sites.get(next) {
                let start = offsets.partition_point(|&(_, end)| end <= site.range.start);
                let end = offsets.partition_point(|&(_, end)| end < site.range.end) + 1;
                // Leave a word near the edge for the next window, which sees what follows.
                if to < ids.len() && end + RIGHT > to {
                    break;
                }
                // A word whose tokens also cover other text cannot be replaced on its own.
                if offsets
                    .get(start)
                    .is_some_and(|token| token.0 == site.range.start)
                    && offsets
                        .get(end - 1)
                        .is_some_and(|token| token.1 == site.range.end)
                {
                    places.push(Place {
                        site: next,
                        start: start - from + 1,
                        end: end - from + 1,
                        space: text[..site.range.start].ends_with(' '),
                    });
                }
                next += 1;
            }
            let input: Vec<i64> = std::iter::once(BOS)
                .chain(ids[from..to].iter().copied())
                .collect();
            self.score_window(&input, &places, sites, sides, margins, &mut gains)
                .await?;
            if to == ids.len() {
                break;
            }
            from = to - OVERLAP;
        }
        Ok(gains)
    }

    async fn score_window(
        &self,
        input: &[i64],
        places: &[Place],
        sites: &[Site],
        sides: Sides,
        margins: &Margins,
        gains: &mut [Vec<f32>],
    ) -> Result<(), CorrectionError> {
        if places.is_empty() {
            return Ok(());
        }
        let context = |place: &Place| {
            if sides == Sides::Neither {
                1
            } else {
                place.start
            }
        };
        let after = |place: &Place| {
            let end = if sides == Sides::Both {
                (place.end + RIGHT).min(input.len())
            } else {
                place.end
            };
            &input[place.end..end]
        };
        // First pass: the text as written, and the first token of every candidate.
        let mut pass = Pass::over(input);
        let mut written = Vec::new();
        let mut firsts = Vec::new();
        for (index, place) in places.iter().enumerate() {
            let tokens = &input[place.start..place.end];
            written.push(if sides == Sides::Neither {
                pass.branch(place.start, 1, tokens)
            } else {
                (place.start..place.end + after(place).len())
                    .map(|at| pass.pick(at - 1, input[at]))
                    .collect()
            });
            for (candidate, one) in sites[place.site].candidates.iter().enumerate() {
                let space = if place.space { " " } else { "" };
                let tokens = self.encode(&format!("{space}{}", one.text))?;
                let Some(&first) = tokens.first() else {
                    continue;
                };
                let pick = pass.pick(context(place) - 1, first);
                firsts.push((pick, index, candidate, tokens));
            }
        }
        let scores = self.run(&pass).await?;
        let sum = |picks: &[usize]| -> f32 { picks.iter().map(|&pick| scores[pick]).sum() };
        // Each word as written, then the same without what follows it.
        let written: Vec<(f32, f32)> = written
            .iter()
            .zip(places)
            .map(|(picks, place)| (sum(picks), sum(&picks[..place.end - place.start])))
            .collect();

        // The rest of a candidate cannot score above zero, so this is an upper bound.
        let mut branches = Vec::new();
        for (pick, index, candidate, mut tokens) in firsts {
            let place = &places[index];
            let bound = scores[pick] - written[index].0;
            let one = &sites[place.site].candidates[candidate];
            tokens.extend(after(place));
            if tokens.len() == 1 {
                gains[place.site][candidate] = bound;
            } else if !margins.rules_out(one, bound) {
                branches.push(Branch {
                    place: index,
                    candidate,
                    fit: scores[pick] - written[index].1 - one.cost,
                    tokens,
                });
            }
        }
        branches.sort_by(|a, b| b.fit.total_cmp(&a.fit));
        let mut pass = Pass::over(input);
        let mut picks = Vec::new();
        let mut used = 0;
        for branch in &branches {
            used += branch.tokens.len() - 1;
            if used > self.branch_tokens {
                break;
            }
            let place = &places[branch.place];
            picks.push(pass.branch(place.start, context(place), &branch.tokens));
        }
        if picks.is_empty() {
            return Ok(());
        }
        let scores = self.run(&pass).await?;
        for (branch, picks) in branches.iter().zip(picks) {
            let total: f32 = picks.into_iter().map(|pick| scores[pick]).sum();
            gains[places[branch.place].site][branch.candidate] = total - written[branch.place].0;
        }
        Ok(())
    }
}

impl ContextModel for ContextTyping {
    fn gains<'a>(
        &'a self,
        text: &'a str,
        sites: &'a [Site],
        sides: Sides,
        margins: &'a Margins,
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, CorrectionError>> {
        self.score(text, sites, sides, margins).boxed()
    }
}

fn invalid(_: impl std::fmt::Debug) -> CorrectionError {
    CorrectionError::InvalidOutput
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_reads_the_text_before_it_and_itself() {
        let mut pass = Pass::over(&[BOS, 10, 11, 12, 13]);
        // Replace token 11 and keep 12 and 13 after it.
        let picks = pass.branch(2, 2, &[21, 12, 13]);
        assert_eq!(pass.ids, [BOS, 10, 11, 12, 13, 21, 12]);
        assert_eq!(pass.positions, [0, 1, 2, 3, 4, 2, 3]);
        assert_eq!(pass.visible[5..], [(2, 5), (2, 5)]);
        // 21 follows the text, and each later token follows the branch.
        assert_eq!(picks, [0, 1, 2]);
        assert_eq!(pass.picks, [(1, 21), (5, 12), (6, 13)]);
    }
}
