//! Spike (#106): a word-pair model. `scripts/prepare-word-pairs.py` counts which word
//! follows which and stores each count as a cost, `-ln P(word | word before)`.

use std::{fs, ops::Range, path::Path, sync::LazyLock};

use futures::{FutureExt, future::BoxFuture};
use regex::Regex;

use super::context::{ContextModel, Margins, Sides, Site};
use crate::CorrectionError;

/// The script splits its source the same way. Keep the two in step.
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\W\d_]+(?:['’][^\W\d_]+)*|\d[\d.,]*|[.!?\n]|[^\w\s]").unwrap());

/// Cost of a word that the list does not have. The rarest listed words cost about 15.
const UNKNOWN: f32 = 17.0;

pub struct WordPairs {
    words: Vec<String>,
    single: Vec<f32>,
    /// Added to a word's own cost when no pair is stored for the word before it.
    backoff: Vec<f32>,
    rows: Vec<u32>,
    second: Vec<u32>,
    /// Sixteenths of a nat.
    pair: Vec<u8>,
}

impl WordPairs {
    pub fn load(path: &Path) -> Result<Self, CorrectionError> {
        let data = fs::read(path).map_err(|_| CorrectionError::Unavailable)?;
        Self::parse(&data).ok_or(CorrectionError::Unavailable)
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut rest = data.strip_prefix(b"GWP1")?;
        let mut take = |bytes: usize| {
            let (head, tail) = rest.split_at_checked(bytes)?;
            rest = tail;
            Some(head)
        };
        let numbers = |bytes: &[u8]| -> Vec<u32> {
            let (chunks, _) = bytes.as_chunks::<4>();
            chunks
                .iter()
                .map(|four| u32::from_le_bytes(*four))
                .collect()
        };
        let sizes = numbers(take(12)?);
        let [count, pairs, text] = [0, 1, 2].map(|at| sizes[at] as usize);
        let floats = |bytes: &[u8]| numbers(bytes).into_iter().map(f32::from_bits).collect();
        let single = floats(take(count * 4)?);
        let backoff = floats(take(count * 4)?);
        let rows = numbers(take((count + 1) * 4)?);
        let second = numbers(take(pairs * 4)?);
        let pair = take(pairs)?.to_vec();
        let words: Vec<String> = std::str::from_utf8(take(text)?)
            .ok()?
            .split('\n')
            .map(str::to_owned)
            .collect();
        let sound = words.len() == count
            && words.is_sorted()
            && rows.is_sorted()
            && rows.last() == Some(&(pairs as u32));
        sound.then_some(Self {
            words,
            single,
            backoff,
            rows,
            second,
            pair,
        })
    }

    fn word(&self, token: &str) -> Option<usize> {
        let key = match token.chars().next()? {
            '.' | '!' | '?' | '\n' => "<s>".to_owned(),
            first if first.is_numeric() => "<num>".to_owned(),
            first if !first.is_alphabetic() => ",".to_owned(),
            _ => token.to_lowercase().replace('’', "'"),
        };
        self.words.binary_search(&key).ok()
    }

    /// `-ln P(word | before)`. A missing `before` says nothing about the word.
    fn cost(&self, before: Option<usize>, word: Option<usize>) -> f32 {
        let Some(word) = word else {
            return UNKNOWN;
        };
        let Some(before) = before else {
            return self.single[word];
        };
        let row = self.rows[before] as usize..self.rows[before + 1] as usize;
        match self.second[row.clone()].binary_search(&(word as u32)) {
            Ok(at) => f32::from(self.pair[row.start + at]) / 16.0,
            Err(_) => self.backoff[before] + self.single[word],
        }
    }

    fn score(&self, text: &str, site: &Site, sides: Sides) -> Vec<f32> {
        let before = match text[..site.range.start].trim_end_matches([' ', '\t']) {
            "" => "\n",
            left => last_token(left),
        };
        let after = TOKEN
            .find_at(text, site.range.end)
            .map_or("\n", |token| token.as_str());
        let left = (sides != Sides::Neither)
            .then(|| self.word(before))
            .flatten();
        let right = (sides == Sides::Both).then(|| self.word(after)).flatten();
        let cost = |replacement: &str| {
            let (mut last, mut total) = (left, 0.0);
            for token in TOKEN.find_iter(replacement) {
                let word = self.word(token.as_str());
                total += self.cost(last, word);
                last = word;
            }
            if right.is_some() {
                total += self.cost(last, right);
            }
            total
        };
        let written = cost(&text[site.range.clone()]);
        site.candidates
            .iter()
            .map(|candidate| written - cost(&candidate.text))
            .collect()
    }
}

/// The last word or mark of `text`, which does not end in a space.
fn last_token(text: &str) -> &str {
    // Words and numbers are short, so a small tail always holds the whole token.
    let tail = text.floor_char_boundary(text.len().saturating_sub(64));
    let tail: Range<usize> = tail..text.len();
    TOKEN
        .find_iter(&text[tail])
        .last()
        .map_or("\n", |token| token.as_str())
}

impl ContextModel for WordPairs {
    fn gains<'a>(
        &'a self,
        text: &'a str,
        sites: &'a [Site],
        sides: Sides,
        _margins: &'a Margins,
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, CorrectionError>> {
        let gains = sites
            .iter()
            .map(|site| self.score(text, site, sides))
            .collect();
        async move { Ok(gains) }.boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::context::{Candidate, CandidateKind};

    /// Costs: `<s>` 1, `card` 4, `cart` 2. `red card` is stored as cost 0.5.
    fn model() -> WordPairs {
        let words = ["<s>", "card", "cart", "red"];
        let mut data = b"GWP1".to_vec();
        let text = words.join("\n");
        for number in [4, 2, text.len() as u32] {
            data.extend(number.to_le_bytes());
        }
        for value in [1.0f32, 4.0, 2.0, 3.0, 0.5, 0.5, 0.5, 0.5] {
            data.extend(value.to_le_bytes());
        }
        // `card` then `<s>`, and `red` then `card`.
        for number in [0u32, 0, 1, 1, 2, 0, 1] {
            data.extend(number.to_le_bytes());
        }
        data.extend([2, 8]);
        data.extend(text.as_bytes());
        WordPairs::parse(&data).unwrap()
    }

    fn gain(text: &str, word: &str, candidate: &str, sides: Sides) -> f32 {
        let start = text.find(word).unwrap();
        let site = Site {
            range: start..start + word.len(),
            candidates: vec![Candidate {
                text: candidate.into(),
                kind: CandidateKind::Slip,
                cost: 0.0,
            }],
        };
        model().score(text, &site, sides)[0]
    }

    #[test]
    fn the_word_before_and_the_word_after_both_count() {
        // Alone, "cart" is the commoner word.
        assert_eq!(gain("Red cart.", "cart", "card", Sides::Neither), -2.0);
        // After "red": 2.5 for the unseen pair against 0.5.
        assert_eq!(gain("Red cart.", "cart", "card", Sides::Left), 2.0);
        // A full stop after it: 1.5 for the unseen pair against 0.125.
        assert_eq!(gain("Red cart.", "cart", "card", Sides::Both), 3.375);
    }

    #[test]
    fn a_damaged_file_is_refused() {
        assert!(WordPairs::parse(b"GWP1\x01").is_none());
        assert!(WordPairs::parse(b"text").is_none());
    }
}
