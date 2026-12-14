//! Spike (#106): choose among candidate words with the help of the words around them.
//!
//! Fast runs first. A [`CandidateSource`] then lists replacements for words that Fast left
//! alone, and a [`ContextModel`] says how much better each one fits than the word as
//! written. A replacement is offered only when it wins by a margin. Nothing here knows
//! English: the words come from the source and the scores from the model. Only the
//! benchmark builds this engine.

use std::{collections::HashSet, ops::Range};

use futures::{TryStreamExt, future::BoxFuture};

use crate::{
    Correction, CorrectionError, Corrector, Dictionary, diff_llm_corrections,
    pipeline::{MappedSpan, apply_edits, map_untouched_range},
    protected::ProtectedText,
};

/// Why a candidate is on the list. Each kind has its own margin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CandidateKind {
    /// A dictionary word close to a word that no dictionary has.
    Spelling,
    /// Another form of the same word, such as its plural or past tense.
    Form,
    /// A word that people often write for another one.
    Confusion,
    /// A common word that is one keystroke away.
    Slip,
    /// Another choice for a word that Fast respelled: a different candidate, or the word as
    /// typed.
    Recheck,
}

impl CandidateKind {
    pub const ALL: [Self; 5] = [
        Self::Spelling,
        Self::Form,
        Self::Confusion,
        Self::Slip,
        Self::Recheck,
    ];
}

#[derive(Clone)]
pub struct Candidate {
    pub text: String,
    pub kind: CandidateKind,
    /// How unlikely this mistake is, in nats. It is taken off the model's score.
    pub cost: f32,
}

/// One word of the text with its possible replacements. The word as written is always a
/// candidate too: every score is relative to it.
#[derive(Clone)]
pub struct Site {
    pub range: Range<usize>,
    pub candidates: Vec<Candidate>,
}

#[derive(Default)]
pub struct Sites {
    pub sites: Vec<Site>,
    /// Candidates left out because they would add or remove a negation.
    pub negations: usize,
}

pub trait CandidateSource: Send + Sync {
    fn sites(&self, text: &str) -> Sites;
}

/// Which neighbouring words a model may read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sides {
    /// The word alone, to show what the candidates bring without context.
    Neither,
    Left,
    Both,
}

pub trait ContextModel: Send + Sync {
    /// For each candidate of each site: how much likelier the text is with it than as
    /// written, in nats, before [`Candidate::cost`]. A model may return negative infinity
    /// for a candidate that [`Margins::rules_out`].
    fn gains<'a>(
        &'a self,
        text: &'a str,
        sites: &'a [Site],
        sides: Sides,
        margins: &'a Margins,
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, CorrectionError>>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Margins {
    pub spelling: f32,
    pub form: f32,
    pub confusion: f32,
    pub slip: f32,
    pub recheck: f32,
    /// How far the best candidate must be ahead of the next one.
    pub runner_up: f32,
}

impl Margins {
    pub fn of(&self, kind: CandidateKind) -> f32 {
        match kind {
            CandidateKind::Spelling => self.spelling,
            CandidateKind::Form => self.form,
            CandidateKind::Confusion => self.confusion,
            CandidateKind::Slip => self.slip,
            CandidateKind::Recheck => self.recheck,
        }
    }

    /// Whether a candidate can neither win nor come close to the winner, when its gain is at
    /// most `bound`.
    pub fn rules_out(&self, candidate: &Candidate, bound: f32) -> bool {
        bound - candidate.cost < self.of(candidate.kind) - self.runner_up
    }
}

/// Everything about one text that does not depend on the margins.
pub struct Scored {
    text: String,
    fast: Vec<Correction>,
    /// The text with Fast's edits, which is what the model reads.
    after: String,
    spans: Vec<MappedSpan>,
    sites: Vec<Site>,
    gains: Vec<Vec<f32>>,
    pub negations: usize,
}

impl Scored {
    /// How many words had candidates, and how many candidates there were.
    pub fn size(&self) -> (usize, usize) {
        let candidates = self.sites.iter().map(|site| site.candidates.len()).sum();
        (self.sites.len(), candidates)
    }

    pub fn fast(&self) -> &[Correction] {
        &self.fast
    }
}

pub struct ContextCorrector<F, S, M> {
    pub fast: F,
    pub source: S,
    pub model: M,
    pub sides: Sides,
    pub margins: Margins,
    pub dictionary: Dictionary,
}

impl<F: Corrector, S: CandidateSource, M: ContextModel> ContextCorrector<F, S, M> {
    /// Fast's Corrections, plus the ones that context supports.
    pub async fn corrections(&self, text: &str) -> Result<Vec<Correction>, CorrectionError> {
        let scored = self.score(text, &self.margins).await?;
        Ok(self.decide(&scored, &self.margins))
    }

    /// Scores that hold for `margins` and for any stricter ones.
    pub async fn score(&self, text: &str, margins: &Margins) -> Result<Scored, CorrectionError> {
        let fast: Vec<_> = self.fast.correct(text).try_collect().await?;
        let (after, spans) = apply_edits(text, &fast);
        let protected = ProtectedText::new(&after, &self.dictionary.snapshot());
        let Sites {
            mut sites,
            negations,
        } = self.source.sites(&after);
        sites.retain(|site| map_untouched_range(&spans, &site.range).is_some());
        if !fast.is_empty() {
            sites.extend(recheck(text, &spans, &after, self.source.sites(text).sites));
        }
        sites.retain(|site| !site.candidates.is_empty() && !protected.touches_hard(&site.range));
        sites.sort_by_key(|site| site.range.start);
        let gains = self
            .model
            .gains(&after, &sites, self.sides, margins)
            .await?;
        Ok(Scored {
            text: text.to_owned(),
            fast,
            after,
            spans,
            sites,
            gains,
            negations,
        })
    }

    pub fn decide(&self, scored: &Scored, margins: &Margins) -> Vec<Correction> {
        let chosen = choose(&scored.after, &scored.sites, &scored.gains, margins);
        let kept = keep_allowed(&scored.after, chosen, &self.dictionary.snapshot());
        let mut corrections = scored.fast.clone();
        for edit in kept {
            let respelled = scored
                .spans
                .iter()
                .find(|span| span.rewritten == edit.range)
                .map(|span| span.original.clone());
            let range = if let Some(range) = respelled {
                corrections.retain(|earlier| earlier.range != range);
                range
            } else if let Some(range) = map_untouched_range(&scored.spans, &edit.range) {
                range
            } else {
                continue;
            };
            corrections.push(Correction::new(range, edit.replacement));
        }
        // Going back to the word as typed leaves no edit.
        corrections.retain(|edit| scored.text[edit.range.clone()] != edit.replacement);
        corrections.sort_by_key(|edit| (edit.range.start, edit.range.end));
        corrections
    }
}

/// The words that Fast respelled, as sites of the text with Fast's edits. The candidates are
/// the source's other choices and the word as typed, each compared with Fast's choice.
fn recheck(text: &str, spans: &[MappedSpan], after: &str, typed: Vec<Site>) -> Vec<Site> {
    typed
        .into_iter()
        .filter_map(|mut site| {
            let span = spans.iter().find(|span| span.original == site.range)?;
            let pick = &after[span.rewritten.clone()];
            site.candidates
                .retain(|candidate| candidate.kind == CandidateKind::Spelling);
            let cost = site
                .candidates
                .iter()
                .find(|candidate| candidate.text == pick)?
                .cost;
            site.candidates.retain(|candidate| candidate.text != pick);
            site.candidates.push(Candidate {
                text: text[site.range.clone()].to_owned(),
                kind: CandidateKind::Recheck,
                cost: 0.0,
            });
            for candidate in &mut site.candidates {
                candidate.kind = CandidateKind::Recheck;
                candidate.cost -= cost;
            }
            site.range = span.rewritten.clone();
            Some(site)
        })
        .collect()
}

/// The clear winners, strongest first. A word next to a changed word keeps its spelling,
/// because its score was worked out with the old neighbour.
fn choose(text: &str, sites: &[Site], gains: &[Vec<f32>], margins: &Margins) -> Vec<Correction> {
    let mut winners: Vec<(f32, Correction)> = sites
        .iter()
        .zip(gains)
        .filter_map(|(site, gains)| {
            let mut ranked: Vec<(f32, &Candidate)> = site
                .candidates
                .iter()
                .zip(gains)
                .filter(|(candidate, _)| margins.of(candidate.kind).is_finite())
                .map(|(candidate, gain)| {
                    (
                        gain - candidate.cost - margins.of(candidate.kind),
                        candidate,
                    )
                })
                .collect();
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
            let &(lead, best) = ranked.first()?;
            let clear = ranked
                .iter()
                .skip(1)
                .all(|(next, other)| other.text == best.text || lead - next >= margins.runner_up);
            (lead >= 0.0 && clear).then(|| {
                (
                    lead,
                    Correction::new(site.range.clone(), best.text.as_str()),
                )
            })
        })
        .collect();
    winners.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut chosen: Vec<Correction> = Vec::new();
    for (_, edit) in winners {
        let beside = |other: &Correction| {
            let gap = if other.range.end <= edit.range.start {
                other.range.end..edit.range.start
            } else {
                edit.range.end..other.range.start
            };
            !text[gap].contains(char::is_alphanumeric)
        };
        if !chosen.iter().any(beside) {
            chosen.push(edit);
        }
    }
    chosen.sort_by_key(|edit| edit.range.start);
    chosen
}

/// Runs the same checks as an LLM Correction: Protected text and the writer's own forms.
fn keep_allowed(text: &str, edits: Vec<Correction>, words: &HashSet<String>) -> Vec<Correction> {
    if edits.is_empty() {
        return edits;
    }
    let (changed, _) = apply_edits(text, &edits);
    let allowed = diff_llm_corrections(text, &changed, words).unwrap_or_default();
    edits
        .into_iter()
        .filter(|edit| allowed.contains(edit))
        .collect()
}

#[cfg(test)]
mod tests {
    use futures::{FutureExt, StreamExt, executor::block_on, stream};

    use super::*;
    use crate::CorrectionStream;

    struct Fixed(Vec<Correction>);
    impl Corrector for Fixed {
        fn correct<'a>(&'a self, _text: &'a str) -> CorrectionStream<'a> {
            stream::iter(self.0.clone().into_iter().map(Ok)).boxed()
        }
    }

    /// Made-up words, so the tests prove the shared code reads no English.
    struct Words(&'static [(&'static str, &'static str, f32)]);
    impl Words {
        fn gain(&self, word: &str, candidate: &str) -> f32 {
            self.0
                .iter()
                .find(|(old, new, _)| *old == word && *new == candidate)
                .map_or(0.0, |(.., gain)| *gain)
        }
    }
    impl CandidateSource for Words {
        fn sites(&self, text: &str) -> Sites {
            let sites = self
                .0
                .iter()
                .filter_map(|(old, new, _)| {
                    let start = text.find(old)?;
                    Some(Site {
                        range: start..start + old.len(),
                        candidates: vec![Candidate {
                            text: (*new).into(),
                            kind: CandidateKind::Form,
                            cost: 0.0,
                        }],
                    })
                })
                .collect();
            Sites {
                sites,
                negations: 0,
            }
        }
    }
    impl ContextModel for Words {
        fn gains<'a>(
            &'a self,
            text: &'a str,
            sites: &'a [Site],
            _sides: Sides,
            _margins: &'a Margins,
        ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, CorrectionError>> {
            let gains = sites
                .iter()
                .map(|site| {
                    let word = &text[site.range.clone()];
                    let gain = |candidate: &Candidate| self.gain(word, &candidate.text);
                    site.candidates.iter().map(gain).collect()
                })
                .collect();
            async move { Ok(gains) }.boxed()
        }
    }

    const MARGINS: Margins = Margins {
        spelling: 2.0,
        form: 2.0,
        confusion: 2.0,
        slip: 2.0,
        recheck: 2.0,
        runner_up: 1.0,
    };

    fn run(
        text: &str,
        fast: Vec<Correction>,
        words: &'static [(&'static str, &'static str, f32)],
        dictionary: &[&str],
    ) -> String {
        let protected = Dictionary::default();
        protected.replace(dictionary.iter().map(|word| (*word).to_owned()));
        let corrector = ContextCorrector {
            fast: Fixed(fast),
            source: Words(words),
            model: Words(words),
            sides: Sides::Both,
            margins: MARGINS,
            dictionary: protected,
        };
        let edits = block_on(corrector.corrections(text)).unwrap();
        apply_edits(text, &edits).0
    }

    #[test]
    fn only_a_clear_gain_changes_a_word() {
        assert_eq!(
            run(
                "zorb vekta mipple dranto",
                vec![],
                &[("zorb", "zorbs", 2.5), ("mipple", "mipples", 1.5)],
                &[]
            ),
            "zorbs vekta mipple dranto"
        );
    }

    #[test]
    fn words_that_fast_changed_and_protected_text_stay() {
        // Fast's longer word moves every later range.
        assert_eq!(
            run(
                "zrb vekta mipple dranto `quilp` snerd",
                vec![Correction::new(0..3, "zorbinex")],
                &[
                    ("zorbinex", "zorb", 9.0),
                    ("mipple", "mipples", 9.0),
                    ("quilp", "quilps", 9.0),
                    ("snerd", "snerds", 9.0),
                ],
                &["snerd"]
            ),
            "zorbinex vekta mipples dranto `quilp` snerd"
        );
    }

    #[test]
    fn of_two_neighbours_only_the_stronger_changes() {
        assert_eq!(
            run(
                "vekta zorb mipple dranto",
                vec![],
                &[("zorb", "zorbs", 3.0), ("mipple", "mipples", 4.0)],
                &[]
            ),
            "vekta zorb mipples dranto"
        );
    }

    /// A typed word with two spelling candidates, of which Fast took the first.
    struct Typed;
    impl CandidateSource for Typed {
        fn sites(&self, text: &str) -> Sites {
            let candidate = |text: &str| Candidate {
                text: text.into(),
                kind: CandidateKind::Spelling,
                cost: 3.0,
            };
            let sites = text
                .find("zrob")
                .map(|start| Site {
                    range: start..start + 4,
                    candidates: vec![candidate("zorb"), candidate("zrobe")],
                })
                .into_iter()
                .collect();
            Sites {
                sites,
                negations: 0,
            }
        }
    }

    fn rechecked(gains: &'static [(&'static str, &'static str, f32)]) -> String {
        let corrector = ContextCorrector {
            fast: Fixed(vec![Correction::new(6..10, "zorb")]),
            source: Typed,
            model: Words(gains),
            sides: Sides::Both,
            margins: MARGINS,
            dictionary: Dictionary::default(),
        };
        let text = "vekta zrob mipple dranto";
        apply_edits(text, &block_on(corrector.corrections(text)).unwrap()).0
    }

    #[test]
    fn context_can_replace_or_undo_a_spelling_that_fast_chose() {
        assert_eq!(
            rechecked(&[("zorb", "zrobe", 3.0), ("zorb", "zrob", -2.0)]),
            "vekta zrobe mipple dranto"
        );
        // The word as typed has no edit cost, so it starts 3 nats ahead of Fast's choice.
        assert_eq!(
            rechecked(&[("zorb", "zrob", -0.5)]),
            "vekta zrob mipple dranto"
        );
        assert_eq!(
            rechecked(&[("zorb", "zrob", -2.0)]),
            "vekta zorb mipple dranto"
        );
    }
}
