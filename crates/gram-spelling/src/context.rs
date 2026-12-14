//! Spike (#106): English candidate words for the context engine in gram-core.
//!
//! Three sources: Harper's spelling candidates for a word no dictionary has, the other
//! forms of a known word, and known words that people mix up. A model picks from this list
//! and never writes a word of its own.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{Arc, LazyLock},
};

use gram_core::engines::context::{Candidate, CandidateKind, CandidateSource, Site, Sites};
use harper_core::{
    Dialect, IrregularNouns, IrregularVerbs,
    spell::{CanonicalWordId, Dictionary, FstDictionary, spelling_candidates},
};

use crate::{
    CANDIDATES, capitalize_first,
    confidence::{self, frequency},
    is_all_lowercase,
};

/// Words that are often written for one another, written down from general knowledge of
/// English usage. A contraction's other half is here because it is a different word.
const CONFUSED: &str = "\
    their/there/they're your/you're/you its/it's whose/who's were/where/we're/was then/than \
    to/too/two of/off of/have lose/loose affect/effect accept/except advice/advise past/passed \
    weather/whether quite/quiet/quit that/than now/know new/knew no/know here/hear by/buy/bye \
    led/lead breath/breathe principal/principle later/latter brake/break peace/piece \
    right/write/rite are/our a/an/and the/they/then/them this/these that/those who/whom \
    which/witch lets/let's well/we'll ill/i'll id/i'd hell/he'll shell/she'll cant/can't \
    wont/won't wed/we'd say/says device/devise practice/practise personal/personnel \
    complement/compliment desert/dessert stationary/stationery cite/site/sight council/counsel \
    moral/morale precede/proceed beside/besides farther/further fewer/less much/many some/any \
    though/through/thought/tough threw/through plain/plane steal/steel sale/sail week/weak \
    meet/meat see/sea be/bee for/four for/from one/won our/hour son/sun tail/tale wait/weight \
    way/weigh wood/would bare/bear board/bored cell/sell role/roll route/root scene/seen \
    aloud/allowed altogether/together already/ready choose/chose costumer/customer";

/// Small words that follow a verb or a noun by habit (`interested on` → `in`).
const PREPOSITIONS: &str = "in/on/at/to/for/of/from/with/by/into/about/as/over";

/// Words that carry a negation.
const NEGATIONS: &str = "no not cannot never nor neither none nothing nobody nowhere without";
/// Verbs that take `n't`, without it.
const NOT_VERBS: &str = "\
    ai are ca could did do does had has have is might must need sha should was were wo would";

const BE_HAVE_DO: &str = "\
    be/am/is/are/was/were/been/being have/has/had/having do/does/did/done/doing \
    go/goes/went/gone/going";

/// A slip is only looked for among this many of the commonest words.
const COMMON_WORDS: usize = 5_000;

/// Costs, in nats, of one unit of `confidence::typo_cost`.
const COST_PER_EDIT: f32 = 3.0;

/// Finds the candidates for each word of an English text.
pub struct EnglishCandidates {
    dictionary: Arc<FstDictionary>,
    verbs: Arc<IrregularVerbs>,
    nouns: Arc<IrregularNouns>,
    common: HashSet<&'static str>,
    confused: HashMap<&'static str, Vec<&'static str>>,
    irregular: HashMap<&'static str, Vec<&'static str>>,
    /// `taken` → `take`. Harper finds a verb only by its lemma or its past tense.
    participles: HashMap<String, &'static str>,
}

static NOT_FORMS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let verbs = NOT_VERBS
        .split_ascii_whitespace()
        .flat_map(|verb| [format!("{verb}n't"), format!("{verb}nt")]);
    let words = NEGATIONS.split_ascii_whitespace().map(str::to_owned);
    words.chain(verbs).collect()
});

/// Whether the word holds a negation. `dont` counts, so `dont` → `don't` adds none.
fn negates(word: &str) -> bool {
    NOT_FORMS.contains(word) || word.ends_with("n't")
}

/// Every word of a set, with the other words of all its sets.
fn partners(sets: &'static str) -> HashMap<&'static str, Vec<&'static str>> {
    let mut map: HashMap<_, Vec<_>> = HashMap::new();
    for set in sets.split_ascii_whitespace() {
        for word in set.split('/') {
            let others = map.entry(word).or_default();
            for other in set.split('/').filter(|other| *other != word) {
                if !others.contains(&other) {
                    others.push(other);
                }
            }
        }
    }
    map
}

impl Default for EnglishCandidates {
    fn default() -> Self {
        Self::new()
    }
}

impl EnglishCandidates {
    pub fn new() -> Self {
        let mut confused = partners(CONFUSED);
        for (word, others) in partners(PREPOSITIONS) {
            let known = confused.entry(word).or_default();
            others.into_iter().for_each(|other| {
                if !known.contains(&other) {
                    known.push(other);
                }
            });
        }
        let common = confidence::commonest(COMMON_WORDS);
        let verbs = IrregularVerbs::curated();
        let participles = common
            .iter()
            .filter_map(|lemma| {
                let participle = verbs.get_past_participle_for_lemma(lemma)?;
                Some((participle.to_owned(), *lemma))
            })
            .collect();
        Self {
            dictionary: FstDictionary::curated(),
            verbs,
            nouns: IrregularNouns::curated(),
            common,
            participles,
            confused,
            irregular: partners(BE_HAVE_DO),
        }
    }

    /// Whether US and British English both have the word.
    fn accepts(&self, word: &str) -> bool {
        self.dictionary
            .get_word_metadata_str(word)
            .is_some_and(|meta| {
                meta.dialects.is_dialect_enabled(Dialect::American)
                    && meta.dialects.is_dialect_enabled(Dialect::British)
            })
    }

    fn candidates(&self, word: &str, dropped: &mut usize) -> Vec<Candidate> {
        let known = self.dictionary.contains_word_str(word);
        let mut list: Vec<Candidate> = Vec::new();
        let mut add = |text: String, kind, cost| {
            if text != word && !list.iter().any(|other| other.text == text) {
                list.push(Candidate { text, kind, cost });
            }
        };
        for &other in self.confused.get(word).into_iter().flatten() {
            add(other.to_owned(), CandidateKind::Confusion, 0.0);
        }
        if known {
            for form in self.forms(word) {
                add(form, CandidateKind::Form, 0.0);
            }
            for (other, cost) in self.slips(word) {
                add(other, CandidateKind::Slip, cost * COST_PER_EDIT);
            }
        } else if is_all_lowercase(word) && word.len() >= 3 && !confidence::is_settled(word) {
            let letters: Vec<char> = word.chars().collect();
            for (other, _) in
                spelling_candidates(&letters, &*self.dictionary, Dialect::American, CANDIDATES)
            {
                let other = other.iter().collect::<String>().to_lowercase();
                if let Some(cost) = confidence::typo_cost(word, &other)
                    && self.accepts(&other)
                {
                    add(other, CandidateKind::Spelling, cost * COST_PER_EDIT);
                }
            }
        }
        let before = list.len();
        list.retain(|candidate| negates(&candidate.text) == negates(word));
        *dropped += before - list.len();
        list
    }

    /// The inflections of the word's own lemma that both dialects accept.
    fn forms(&self, word: &str) -> Vec<String> {
        if let Some(forms) = self.irregular.get(word) {
            return forms.iter().map(|&form| form.to_owned()).collect();
        }
        let mut forms: Vec<String> = Vec::new();
        for lemma in self.lemmas(word) {
            let pasts = self.verbs.get_pasts_for_lemma(&lemma);
            // Harper lists `taking` as a word of its own.
            let mut made: Vec<String> = regular_forms(&lemma)
                .filter(|form| {
                    self.derives(form, &lemma) || pasts.is_some() && form.ends_with("ing")
                })
                .collect();
            if let Some((past, participle)) = pasts {
                // `putted` and `singly` belong to other words.
                made.retain(|form| !form.ends_with("ed") && !form.ends_with("ly"));
                made.extend([past.to_owned(), participle.to_owned()]);
            }
            made.extend(
                self.nouns
                    .get_plural_for_singular(&lemma)
                    .map(str::to_owned),
            );
            made.push(lemma);
            for form in made {
                let plain = form.strip_suffix("'s").unwrap_or(&form);
                if form != word
                    && !forms.contains(&form)
                    && frequency(plain).is_some()
                    && self.accepts(&form)
                {
                    forms.push(form);
                }
            }
        }
        forms
    }

    /// The words that this word can be an inflection of, itself included.
    fn lemmas(&self, word: &str) -> Vec<String> {
        let mut lemmas: Vec<String> = Vec::new();
        if let Some(meta) = self.dictionary.get_word_metadata_str(word) {
            for id in meta.derived_from.iter() {
                let Some(base) = self.dictionary.get_word_from_id(id) else {
                    continue;
                };
                let base: String = base.iter().collect();
                if regular_forms(&base).any(|form| form == word) {
                    lemmas.push(base);
                }
            }
        }
        lemmas.extend(self.verbs.get_lemma_for_preterite(word).map(str::to_owned));
        lemmas.extend(self.participles.get(word).map(|&lemma| lemma.to_owned()));
        lemmas.extend(self.nouns.get_singular_for_plural(word).map(str::to_owned));
        if lemmas.is_empty() {
            lemmas.push(word.to_owned());
        }
        lemmas
    }

    fn derives(&self, form: &str, lemma: &str) -> bool {
        let id = CanonicalWordId::from_word_str(lemma);
        self.dictionary
            .get_word_metadata_str(form)
            .is_some_and(|meta| meta.derived_from.contains(id))
    }

    /// Common words one keystroke away: a swapped pair, or one letter missing, added or
    /// typed for another.
    fn slips(&self, word: &str) -> Vec<(String, f32)> {
        let letters: Vec<char> = word.chars().collect();
        if letters.len() < 2 || !letters.iter().all(char::is_ascii_lowercase) {
            return Vec::new();
        }
        let mut made = HashSet::new();
        for at in 0..=letters.len() {
            for letter in 'a'..='z' {
                let mut longer = letters.clone();
                longer.insert(at, letter);
                made.insert(longer);
                if at < letters.len() {
                    let mut other = letters.clone();
                    other[at] = letter;
                    made.insert(other);
                }
            }
            if at < letters.len() {
                let mut shorter = letters.clone();
                shorter.remove(at);
                made.insert(shorter);
            }
            if at + 1 < letters.len() {
                let mut swapped = letters.clone();
                swapped.swap(at, at + 1);
                made.insert(swapped);
            }
        }
        let mut slips: Vec<(String, f32)> = made
            .into_iter()
            .map(|other| other.into_iter().collect::<String>())
            .filter(|other| other != word && self.common.contains(other.as_str()))
            .filter(|other| self.accepts(other))
            .filter_map(|other| {
                let cost = confidence::typo_cost(word, &other)?;
                Some((other, cost))
            })
            .collect();
        slips.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        slips
    }
}

/// The regular inflections of a lemma. Some are not words, so the caller checks them.
/// `-er` and `-est` are left out: `walker` is another word, and `big` for `bigger` changes
/// the meaning.
fn regular_forms(lemma: &str) -> impl Iterator<Item = String> {
    let mut forms: Vec<String> = ["s", "es", "ed", "d", "ing", "ly", "'s"]
        .map(|suffix| format!("{lemma}{suffix}"))
        .into();
    if let Some(stem) = lemma.strip_suffix('y') {
        forms.extend(["ies", "ied", "ily"].map(|suffix| format!("{stem}{suffix}")));
    }
    if let Some(stem) = lemma.strip_suffix('e') {
        forms.extend(["ing", "y"].map(|suffix| format!("{stem}{suffix}")));
    }
    if let Some(last) = lemma.chars().last() {
        forms.extend(["ed", "ing"].map(|suffix| format!("{lemma}{last}{suffix}")));
    }
    forms.into_iter()
}

fn words(text: &str) -> impl Iterator<Item = Range<usize>> {
    let is_letter = |c: char| c.is_alphabetic() || c == '\'' || c == '’';
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + text[at..].find(char::is_alphanumeric)?;
        let end = text[start..]
            .find(|c: char| !(c.is_alphanumeric() || is_letter(c) || c == '_'))
            .map_or(text.len(), |length| start + length);
        at = end;
        // A closing quote is not part of the word.
        let trimmed = text[start..end].trim_end_matches(['\'', '’']);
        Some(start..start + trimmed.len())
    })
    .filter(move |range| text[range.clone()].chars().all(is_letter))
}

impl CandidateSource for EnglishCandidates {
    fn sites(&self, text: &str) -> Sites {
        let mut found = Sites::default();
        for range in words(text) {
            // Half of a hyphenated word is not a word of its own.
            if text[..range.start].ends_with('-') || text[range.end..].starts_with('-') {
                continue;
            }
            let word = &text[range.clone()];
            let mut letters = word.chars();
            let capital = letters.next().is_some_and(char::is_uppercase);
            // Names, initials and shouting are the writer's own. Protected text covers names.
            if letters.any(char::is_uppercase) {
                continue;
            }
            let lower = word.to_lowercase().replace('’', "'");
            // A capital on a word no dictionary has is most likely a name.
            if capital && !self.dictionary.contains_word_str(&lower) {
                continue;
            }
            let mut candidates = self.candidates(&lower, &mut found.negations);
            for candidate in &mut candidates {
                if capital || candidate.text.starts_with("i'") || candidate.text == "i" {
                    candidate.text = capitalize_first(&candidate.text);
                }
                if word.contains('’') {
                    candidate.text = candidate.text.replace('\'', "’");
                }
            }
            if !candidates.is_empty() {
                found.sites.push(Site { range, candidates });
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENGLISH: LazyLock<EnglishCandidates> = LazyLock::new(EnglishCandidates::new);

    fn of(word: &str, kind: CandidateKind) -> Vec<String> {
        let mut list: Vec<_> = ENGLISH
            .candidates(word, &mut 0)
            .into_iter()
            .filter(|candidate| candidate.kind == kind)
            .map(|candidate| candidate.text)
            .collect();
        list.sort();
        list
    }

    /// The words of `text` that have candidates.
    fn sites(text: &str) -> Vec<&str> {
        let sites = ENGLISH.sites(text).sites;
        sites.into_iter().map(|site| &text[site.range]).collect()
    }

    #[test]
    fn forms_stay_with_the_lemma() {
        for (word, forms) in [
            ("walked", vec!["walk", "walk's", "walking", "walks"]),
            ("cities", vec!["city", "city's"]),
            ("children", vec!["child", "child's"]),
            ("sang", vec!["sing", "sing's", "singing", "sings", "sung"]),
            ("took", vec!["take", "take's", "taken", "takes", "taking"]),
            ("taken", vec!["take", "take's", "takes", "taking", "took"]),
            ("has", vec!["had", "have", "having"]),
        ] {
            assert_eq!(of(word, CandidateKind::Form), forms, "{word}");
        }
        assert!(!of("bigger", CandidateKind::Form).contains(&"big".to_owned()));
    }

    #[test]
    fn a_slip_is_a_common_word_one_keystroke_away() {
        assert!(of("diner", CandidateKind::Slip).contains(&"dinner".to_owned()));
        assert!(of("form", CandidateKind::Slip).contains(&"firm".to_owned()));
        // Two letters differ.
        assert!(!of("form", CandidateKind::Slip).contains(&"fire".to_owned()));
    }

    #[test]
    fn unknown_words_get_spelling_candidates_and_known_ones_do_not() {
        assert!(of("recieve", CandidateKind::Spelling).contains(&"receive".to_owned()));
        assert!(of("receive", CandidateKind::Spelling).is_empty());
        // The regular ending on an irregular verb. The nearest words are other verbs.
        assert!(of("goed", CandidateKind::Spelling).is_empty());
    }

    #[test]
    fn a_candidate_never_adds_or_removes_a_negation() {
        let mut dropped = 0;
        let words: Vec<String> = ["now", "no", "know", "cant", "wont"]
            .iter()
            .flat_map(|word| {
                ENGLISH
                    .candidates(word, &mut dropped)
                    .into_iter()
                    .filter(|candidate| negates(&candidate.text) != negates(word))
                    .map(|candidate| candidate.text)
            })
            .collect();
        assert_eq!(words, Vec::<String>::new());
        assert!(dropped >= 3, "{dropped}");
        // The apostrophe alone changes no meaning.
        assert!(of("cant", CandidateKind::Confusion).contains(&"can't".to_owned()));
    }

    #[test]
    fn names_shouting_and_half_words_are_left_alone() {
        assert_eq!(sites("Zorblat form"), ["form"]);
        assert_eq!(sites("FORM form"), ["form"]);
        assert_eq!(sites("re-form form"), ["form"]);
        assert_eq!(sites("form2 form"), ["form"]);
    }

    #[test]
    fn candidates_keep_the_capital_and_the_apostrophe_of_the_word() {
        let found = ENGLISH.sites("Your sure it’s here").sites;
        let texts = |at: usize| -> Vec<&str> {
            let candidates = &found[at].candidates;
            candidates.iter().map(|one| one.text.as_str()).collect()
        };
        assert!(texts(0).contains(&"You're"));
        assert!(
            found
                .iter()
                .any(|site| site.candidates.iter().any(|c| c.text == "its"))
        );
        let curly = ENGLISH.sites("we think its late but were’ here").sites;
        assert!(!curly.is_empty());
    }
}
