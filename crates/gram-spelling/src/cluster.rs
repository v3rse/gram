//! English spelling clues for a single local model request. The answer still
//! has to pass both Correction diffs against the writer's unmodified input.

use std::{cell::LazyCell, collections::HashSet};

use harper_core::{
    IrregularNouns,
    spell::{Dictionary, MutableDictionary},
};

use crate::confidence::{choose_sentence_start, frequency};

pub struct LocalSpellingInput<'a> {
    original: &'a str,
    text: String,
}

impl<'a> LocalSpellingInput<'a> {
    /// Require a grammar conflict and a likely typo or a second grammar conflict.
    /// A missing final g alone can just be the writer's voice.
    pub fn prepare(original: &'a str, dictionary: &HashSet<String>) -> Option<Self> {
        let body = original.strip_suffix(['.', '!', '?']).unwrap_or(original);
        let sentence = body.rsplit(['.', '!', '?']).next()?.trim_start();
        if !sentence.is_ascii() || original.contains('/') {
            return None;
        }
        let mut words: Vec<_> = sentence.split(' ').collect();
        let plural = double_plural(&words);
        let lexicon = LazyCell::new(MutableDictionary::curated);
        let unknown = |w: &str| frequency(w).is_none() && !lexicon.contains_word_str(w);
        let progressive = |w: &str| {
            lexicon
                .get_word_metadata_str(w)
                .is_some_and(|m| m.is_verb_progressive_form())
        };
        let shortened = |w: &str| w.ends_with("in") && unknown(w) && progressive(&format!("{w}g"));
        // A possessive before an -ing word can be right ("their working hours").
        // Offer a choice only with a second conflict: "were" cannot introduce
        // a location clause with its own subject and present-tense verb.
        let location = words.windows(5).position(|w| {
            contraction_choice(w[0]).is_some()
                && matches!(
                    &w[2..],
                    ["were", "they" | "we" | "you", "are"] | ["were", "he" | "she" | "it", "is"]
                )
                && (progressive(w[1]) || shortened(w[1]))
        });
        let final_choice = match words.as_slice() {
            [.., previous, last]
                if (last.ends_with("in") && frequency(last).is_none())
                    || (plural.is_some() && last.ends_with("ing")) =>
            {
                contraction_choice(previous).map(|_| words.len() - 2)
            }
            _ => None,
        };
        let choice = location.or(final_choice);
        if plural.is_none() && choice.is_none() {
            return None;
        }
        if !plain_words(&words, dictionary) {
            return None;
        }

        if location.is_none()
            && choose_sentence_start(&words[0].to_ascii_lowercase()).is_none()
            && !words.iter().enumerate().skip(1).any(|(i, &w)| {
                (i != 1 || plural.is_none())
                    && w.len() >= 4
                    && !w.ends_with("in")
                    && !w.contains('\'')
                    && unknown(w)
            })
        {
            return None;
        }
        if let Some(base) = plural {
            words[1] = base;
        }
        // Prioritize the verb at the choice, even if a later word also ends in -in.
        let missing_g = if let Some(at) = choice {
            shortened(words[at + 1]).then_some(at + 1)
        } else {
            words
                .iter()
                .rposition(|w| w.ends_with("in") && unknown(w))
                .filter(|&i| i > 0 && shortened(words[i]))
        };
        let full;
        if let Some(at) = missing_g {
            full = format!("{}g", words[at]);
            words[at] = &full;
        }
        if let Some(at) = choice {
            if !progressive(words[at + 1]) {
                return None;
            }
            words[at] = contraction_choice(words[at])?;
            if location.is_some() {
                words[at + 2] = "where";
            }
        }

        let mut text = original.to_owned();
        text.replace_range(body.len() - sentence.len()..body.len(), &words.join(" "));
        Some(Self { original, text })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Reject a lost word, a missing choice or a stray alternative. If the
    /// model simply repeats the choice, keep the writer's original possessive.
    pub fn resolve(&self, mut answer: String) -> Option<String> {
        if answer.split_whitespace().count() < self.original.split_whitespace().count() {
            return None;
        }
        if let Some(either) = self.text.split_whitespace().find(|word| word.contains('/')) {
            let (written, contraction) = either.split_once('/')?;
            let (_, tail) = self.text.split_once(either)?;
            let (chosen, previous) = choice_in_answer(tail, &answer)?;
            let is_choice = |word: &str| {
                word.eq_ignore_ascii_case(written)
                    || word.replace('’', "'").eq_ignore_ascii_case(contraction)
            };
            // A model can copy both alternatives with a space instead of the slash.
            if previous.is_some_and(is_choice) {
                return None;
            }
            if chosen == either {
                let at = answer.rfind(either)?;
                answer.replace_range(at..at + either.len(), written);
            } else if !is_choice(chosen)
                || chosen
                    .chars()
                    .skip(usize::from(previous.is_none()))
                    .any(|c| c.is_ascii_uppercase())
            {
                return None;
            }
        }
        if answer.contains('/') {
            return None;
        }
        // The model often copies a preceding sentence's terminal punctuation.
        if self.original.ends_with(char::is_alphabetic) && answer.ends_with('.') {
            answer.pop();
        }
        Some(answer)
    }
}

// A final choice fixes the last verb in place. A mid-sentence choice only
// anchors the verb and "where <subject> <is/are>". Later words can still change.
fn choice_in_answer<'a>(tail: &'a str, answer: &'a str) -> Option<(&'a str, Option<&'a str>)> {
    let punctuation = ['.', '!', '?'];
    let sentence = answer
        .trim_end()
        .trim_end_matches(punctuation)
        .rsplit(punctuation)
        .next()?;
    let words: Vec<_> = sentence.split_whitespace().collect();
    let anchor: Vec<_> = tail
        .trim_end_matches(punctuation)
        .split_whitespace()
        .take(4)
        .collect();
    let before = match anchor.as_slice() {
        [verb] => words.strip_suffix(&[*verb])?,
        [_, "where", _, _] => {
            let mut matches = words
                .windows(4)
                .enumerate()
                .filter(|(_, span)| *span == anchor);
            let (at, _) = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            &words[..at]
        }
        _ => return None,
    };
    let (chosen, previous) = before.split_last()?;
    Some((*chosen, previous.last().copied()))
}

fn contraction_choice(word: &str) -> Option<&'static str> {
    match word {
        "its" => Some("its/it's"),
        "your" => Some("your/you're"),
        "their" => Some("their/they're"),
        "whose" => Some("whose/who's"),
        _ => None,
    }
}

// A second plural ending can itself make a valid word. Only consider a
// simple subject with a determiner and a conflicting third-person verb.
fn double_plural<'a>(words: &[&'a str]) -> Option<&'a str> {
    let [first, noun, verb, ..] = words else {
        return None;
    };
    let base = noun.strip_suffix('s')?;
    IrregularNouns::curated().get_singular_for_plural(base)?;
    let lexicon = MutableDictionary::curated();
    let first = first.to_ascii_lowercase();
    let determiner = choose_sentence_start(&first).unwrap_or(first);
    (lexicon.get_word_metadata_str(&determiner)?.is_determiner()
        && lexicon
            .get_word_metadata_str(verb)?
            .is_verb_third_person_singular_present_form())
    .then_some(base)
}

// Skip names, Dictionary entries, code and explicit elisions.
fn plain_words(words: &[&str], dictionary: &HashSet<String>) -> bool {
    words.iter().enumerate().all(|(i, word)| {
        !word.is_empty()
            && !dictionary.contains(&word.to_ascii_lowercase())
            && word.bytes().enumerate().all(|(j, b)| {
                b.is_ascii_lowercase()
                    || (i == 0 && j == 0 && b.is_ascii_uppercase())
                    || (b == b'\'' && j > 0 && j + 1 < word.len())
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn informal_endings_real_plurals_and_names_do_not_supply_enough_evidence() {
        for text in [
            "Their car is over there.",
            "We were at the store where you work.",
            "Your team did its best, and you're ready.",
            "We know their working hours.",
            "I think their friends were we are staying.",
            "We saw `their working were they are staying`.",
            "I think their workin' were we are staying.",
            "I enjoy their singing where we live.",
            "They asked if their singing were too loud.",
            "Many peoples live along this river.",
            "Many peoples live alnog this river.",
            "That a report covers several peoples matters grealty.",
            "hey bruh how you doin",
            "I like your singin.",
            "I realy like your singin'.",
            "I realy like your singin voice.",
            "I realy like your violin.",
            "I realy like Your Singin.",
            "Here is Kellys adress.",
            "I beleive Jan knows your comin.",
            "I beleive `your comin`.",
        ] {
            assert!(
                LocalSpellingInput::prepare(text, &HashSet::new()).is_none(),
                "{text}"
            );
        }
    }

    #[test]
    fn location_clue_needs_a_progressive_verb_and_a_separate_clause() {
        let text = "I think their playing were we are staying.";
        let input = LocalSpellingInput::prepare(text, &HashSet::new()).unwrap();
        assert_eq!(
            input.text(),
            "I think their/they're playing where we are staying."
        );
        let good = "I think they're playing where we are staying.";
        assert_eq!(input.resolve(good.into()).as_deref(), Some(good));
        for bad in [
            "I think they're playing were where we are staying.",
            "I think their they're playing where we are staying.",
            "I think they're playing where we were staying.",
            "I think playing where we are staying.",
            "They're playing where we are staying. I think they are here.",
            "I think they're playing where we are playing where we are staying.",
        ] {
            assert_eq!(input.resolve(bad.into()), None);
        }
        for word in ["their", "playing", "were"] {
            assert!(LocalSpellingInput::prepare(text, &HashSet::from([word.into()])).is_none());
        }
    }

    #[test]
    fn sentence_initial_choices_allow_capitalization_but_never_both_alternatives() {
        let text = "their working were they are staying.";
        let input = LocalSpellingInput::prepare(text, &HashSet::new()).unwrap();
        for good in [
            "They're working where they are staying.",
            "They’re working where they are staying.\n",
        ] {
            assert_eq!(input.resolve(good.into()).as_deref(), Some(good));
        }
        for bad in [
            "Their they're working where they are staying.",
            "They’re their working where they are staying.",
            "THEY'RE working where they are staying.",
        ] {
            assert_eq!(input.resolve(bad.into()), None);
        }
    }

    #[test]
    fn location_clue_allows_later_fixes_and_curly_contractions() {
        let text = "I’ve heard their workin were they are stayin on christmas and its cold.";
        let input = LocalSpellingInput::prepare(text, &HashSet::new());
        assert!(input.is_none(), "non-ASCII sentence");
        let text =
            "I’ve heard. I think their workin were they are stayin on christmas and its cold.";
        let input = LocalSpellingInput::prepare(text, &HashSet::new()).unwrap();
        assert_eq!(
            input.text(),
            "I’ve heard. I think their/they're working where they are stayin on christmas and its cold."
        );
        let good = "I’ve heard. I think they’re working where they are staying on Christmas and it's cold.";
        assert_eq!(input.resolve(good.into()).as_deref(), Some(good));
        assert_eq!(
            input.resolve(good.replace("they’re", "they’re their")),
            None
        );
        assert_eq!(
            input.resolve(good.replace("where they are", "where they aren't")),
            None
        );
    }

    #[test]
    fn a_non_verb_does_not_displace_an_independent_plural_clue() {
        let text = "Teh peoples jumps when their friends were they are staying.";
        let input = LocalSpellingInput::prepare(text, &HashSet::new()).unwrap();
        assert_eq!(
            input.text(),
            "Teh people jumps when their friends were they are staying."
        );
    }

    #[test]
    fn model_can_choose_the_contraction_when_the_verb_needs_a_subject() {
        let input = LocalSpellingInput::prepare("I beleive your jokin.", &HashSet::new()).unwrap();
        assert_eq!(input.text(), "I beleive your/you're joking.");
        let answer = "I believe you're joking.";
        assert_eq!(input.resolve(answer.into()).as_deref(), Some(answer));
    }

    #[test]
    fn a_final_verb_allows_either_reading_but_no_leaked_choices_or_missing_words() {
        let input =
            LocalSpellingInput::prepare("We met. I realy like your singin", &HashSet::new())
                .unwrap();
        assert_eq!(input.text(), "We met. I realy like your/you're singing");
        for (answer, resolved) in [
            (
                "We met. I really like your singing.",
                "We met. I really like your singing",
            ),
            (
                "We met. I really like your/you're singing",
                "We met. I really like your singing",
            ),
        ] {
            assert_eq!(input.resolve(answer.into()).as_deref(), Some(resolved));
        }
        for answer in [
            "We met. I really like your / you're singing",
            "We met. I really like my/your singing",
            "We met. I really like singing",
            "We met. I really like the singing",
            "We met. I really like your",
        ] {
            assert_eq!(input.resolve(answer.into()), None, "{answer}");
        }
    }
}
