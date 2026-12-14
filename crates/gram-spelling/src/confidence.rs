//! Confidence rules for spelling suggestions.
//!
//! Harper lists candidates for a word its dictionaries reject, and the engine
//! used to take the first one. That first suggestion is sometimes another word
//! entirely (`aple` → `able`, `writting` → `writhing`). Apply-and-undo applies
//! a Correction without asking, so the engine now picks a replacement only when
//! it is sure, and says nothing otherwise. A missed error beats a wrong change.
//!
//! A candidate passes when it:
//!
//! 1. is accepted by both the US and the British dictionary;
//! 2. is a common word in the bundled frequency list (this drops rare forms
//!    such as `ells` or `bayed` that affix rules produce);
//! 3. is a regular form of the typo's own word when the typo is a known word
//!    plus `-ing`, `-ed` or `-s` (`runned` is not `runner`, `writed` is not
//!    `writhed`).
//!
//! Candidates are ranked by a keyboard-aware edit cost, adjusted for how common
//! the word is. The best one wins only if it passes the checks above and is
//! clearly ahead of the runner-up, and the typo is not the regular ending on an
//! irregular verb (`puted`, `goed`).

use std::{collections::HashMap, sync::LazyLock};

/// Word counts: `frequency_dictionary_en_82_765.txt` from SymSpell (MIT), built
/// from Google Books Ngram data (CC BY 3.0) and SCOWL. `data/THIRD-PARTY.md`
/// and the root `NOTICE` carry the notices; ship them with every build.
const FREQUENCIES: &str = include_str!("../data/frequency_dictionary_en_82_765.txt");

/// Each decade of word frequency is worth this much edit cost.
const FREQUENCY_WEIGHT: f32 = 0.15;
/// The best candidate must beat the runner-up by this much.
const MARGIN: f32 = 0.3;
/// Harper's own score (lower is better) counts for this much per point. It
/// knows rules a cost model does not, such as `dont` → `don't`.
const HARPER_WEIGHT: f32 = 0.02;
/// A candidate that needs more edit cost than this is never offered.
const MAX_COST: f32 = 1.7;
/// Maximum edit cost for fuzzy matching a misspelled fused compound (`eveytime` -> `every time`).
const FUSED_FUZZY_MAX_COST: f32 = 1.0;
/// Shortest fused compound eligible for fuzzy (1-edit) matching.
const FUSED_FUZZY_MIN_LEN: usize = 7;
/// A typo this common in the list is a real word the dictionaries lack.
const KNOWN_WORD: f32 = 5.0;
/// Shortest stem that identifies a word family.
const MIN_STEM: usize = 3;

/// Unambiguous fused two-word typos rejected by both US and British dictionaries.
const FUSED_COMPOUNDS: &[(&str, &str)] = &[
    ("alot", "a lot"),
    ("aswell", "as well"),
    ("atleast", "at least"),
    ("bestfriend", "best friend"),
    ("eachother", "each other"),
    ("eventhough", "even though"),
    ("everytime", "every time"),
    ("highschool", "high school"),
    ("icecream", "ice cream"),
    ("infact", "in fact"),
    ("infront", "in front"),
    ("noone", "no one"),
    ("ofcourse", "of course"),
    ("thankyou", "thank you"),
];

/// Explicit sentence-initial TitleCase typos. Fuzzy matching on capitalized words
/// corrupts real names and brands (`Nana` -> `Naan`, `Tunde` -> `Tuned`, `Noor` -> `Nor`,
/// `Astro` -> `Astor`), so sentence-initial capitalized corrections use only this
/// explicit table (plus non-surname fused compounds).
const SENTENCE_START_TYPOS: &[(&str, &str)] = &[
    ("abotu", "about"),
    ("abuot", "about"),
    ("adn", "and"),
    ("adress", "address"),
    ("agian", "again"),
    ("ahve", "have"),
    ("alwasy", "always"),
    ("alwyas", "always"),
    ("anotehr", "another"),
    ("anoter", "another"),
    ("arent", "aren't"),
    ("beacuse", "because"),
    ("becasue", "because"),
    ("becuase", "because"),
    ("befroe", "before"),
    ("beleive", "believe"),
    ("belive", "believe"),
    ("beofre", "before"),
    ("betwen", "between"),
    ("coudl", "could"),
    ("couldnt", "couldn't"),
    ("definately", "definitely"),
    ("definatly", "definitely"),
    ("didnt", "didn't"),
    ("diferent", "different"),
    ("diffrent", "different"),
    ("doesnt", "doesn't"),
    ("dont", "don't"),
    ("everthing", "everything"),
    ("everythign", "everything"),
    ("eveytime", "every time"),
    ("evrytime", "every time"),
    ("firts", "first"),
    ("fomr", "from"),
    ("frist", "first"),
    ("hadnt", "hadn't"),
    ("hasnt", "hasn't"),
    ("havent", "haven't"),
    ("helo", "hello"),
    ("hllo", "hello"),
    ("howevr", "however"),
    ("howver", "however"),
    ("hte", "the"),
    ("hvae", "have"),
    ("immediatly", "immediately"),
    ("importnat", "important"),
    ("intrested", "interested"),
    ("isnt", "isn't"),
    ("jsut", "just"),
    ("maek", "make"),
    ("mayeb", "maybe"),
    ("mkae", "make"),
    ("myabe", "maybe"),
    ("neccessary", "necessary"),
    ("occured", "occurred"),
    ("peolpe", "people"),
    ("peopel", "people"),
    ("plase", "please"),
    ("pleae", "please"),
    ("plesae", "please"),
    ("poeple", "people"),
    ("probaby", "probably"),
    ("probaly", "probably"),
    ("raelly", "really"),
    ("realy", "really"),
    ("recieve", "receive"),
    ("recieved", "received"),
    ("remeber", "remember"),
    ("remmeber", "remember"),
    ("seperate", "separate"),
    ("shoudl", "should"),
    ("shouldnt", "shouldn't"),
    ("soemthing", "something"),
    ("someting", "something"),
    ("sometiems", "sometimes"),
    ("sorrry", "sorry"),
    ("succesful", "successful"),
    ("tahnk", "thank"),
    ("tahnks", "thanks"),
    ("tahnsk", "thanks"),
    ("taht", "that"),
    ("teh", "the"),
    ("tehir", "their"),
    ("thansk", "thanks"),
    ("theres", "there's"),
    ("theyre", "they're"),
    ("thier", "their"),
    ("thnak", "thank"),
    ("thnaks", "thanks"),
    ("thsi", "this"),
    ("tht", "that"),
    ("tihs", "this"),
    ("tommorow", "tomorrow"),
    ("tommorrow", "tomorrow"),
    ("tomorow", "tomorrow"),
    ("untill", "until"),
    ("waht", "what"),
    ("wasnt", "wasn't"),
    ("wehn", "when"),
    ("werent", "weren't"),
    ("whcih", "which"),
    ("wher", "where"),
    ("whne", "when"),
    ("whre", "where"),
    ("whta", "what"),
    ("wihch", "which"),
    ("wiht", "with"),
    ("woudl", "would"),
    ("wouldnt", "wouldn't"),
    ("wtih", "with"),
];

static WORDS: LazyLock<HashMap<&'static str, f32>> = LazyLock::new(|| {
    FREQUENCIES
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let (word, count) = line.split_once(' ')?;
            Some((word, count.trim().parse::<f64>().ok()?.log10() as f32))
        })
        .collect()
});

/// Log10 of the word's count, if it is in the list.
pub(crate) fn frequency(word: &str) -> Option<f32> {
    WORDS.get(word).copied()
}

/// Pick the one replacement to offer for a lowercase `typo`, or `None` to stay silent.
///
/// `candidates` are lowercase words both dictionaries accept, each with
/// Harper's score, in any order.
pub(crate) fn choose(
    typo: &str,
    candidates: impl IntoIterator<Item = (String, i32)>,
) -> Option<String> {
    // A word that is common in text but missing from Harper (`lol`) is not a typo.
    if frequency(typo).is_some_and(|log| log >= KNOWN_WORD) {
        return None;
    }
    if let Some((_, split)) = FUSED_COMPOUNDS.iter().find(|(fused, _)| *fused == typo) {
        return Some((*split).to_owned());
    }
    if irregular_past(typo) {
        return None;
    }
    let typo_chars: Vec<char> = typo.chars().collect();
    // Rank every candidate, including other word families: when the best match
    // is another word (`studing` is closer to `studying` than to `studding`),
    // the winner among the rest is a weaker guess, so stay silent.
    let mut ranked: Vec<(f32, bool, String)> = candidates
        .into_iter()
        .filter(|(candidate, _)| candidate != typo)
        .filter_map(|(candidate, harper)| {
            let log = frequency(&candidate)?;
            let cost = edit_cost(&typo_chars, &candidate.chars().collect::<Vec<_>>());
            (cost <= MAX_COST).then(|| {
                (
                    cost - FREQUENCY_WEIGHT * log + HARPER_WEIGHT * harper as f32,
                    same_family(typo, &candidate),
                    candidate,
                )
            })
        })
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut ranked = ranked.into_iter();
    if let Some((best, family, word)) = ranked.next() {
        if !family {
            return None;
        }
        return match ranked.next() {
            Some((second, ..)) if second - best < MARGIN => None,
            _ => Some(word),
        };
    }
    fuzzy_fused_compound(&typo_chars)
}

/// A word that the context spike must leave alone for the same reasons as `choose`.
#[cfg(feature = "hex-spike")]
pub(crate) fn is_settled(typo: &str) -> bool {
    frequency(typo).is_some_and(|log| log >= KNOWN_WORD) || irregular_past(typo)
}

/// Edit cost of a listed word that is close enough to offer.
#[cfg(feature = "hex-spike")]
pub(crate) fn typo_cost(typo: &str, candidate: &str) -> Option<f32> {
    frequency(candidate)?;
    let letters = |word: &str| word.chars().collect::<Vec<_>>();
    let cost = edit_cost(&letters(typo), &letters(candidate));
    (cost <= MAX_COST).then_some(cost)
}

/// The commonest words of the list.
#[cfg(feature = "hex-spike")]
pub(crate) fn commonest(count: usize) -> std::collections::HashSet<&'static str> {
    let mut words: Vec<_> = WORDS.iter().collect();
    words.sort_by(|a, b| b.1.total_cmp(a.1).then_with(|| a.0.cmp(b.0)));
    words
        .into_iter()
        .take(count)
        .map(|(word, _)| *word)
        .collect()
}

/// Explicit lookup for sentence-initial TitleCase typos (`Teh` -> `The`, `Eveytime` -> `Every time`).
/// Never runs fuzzy search so real names and brands stay untouched.
pub(crate) fn choose_sentence_start(lower: &str) -> Option<String> {
    if let Some((_, replacement)) = SENTENCE_START_TYPOS.iter().find(|(typo, _)| *typo == lower) {
        return Some((*replacement).to_owned());
    }
    // `Aswell`, `Infront` and `Noone` are also real surnames/brand names; fix them only in lowercase.
    if matches!(lower, "aswell" | "infront" | "noone") {
        return None;
    }
    FUSED_COMPOUNDS
        .iter()
        .find(|(fused, _)| *fused == lower)
        .map(|(_, split)| (*split).to_owned())
}

fn fuzzy_fused_compound(typo_chars: &[char]) -> Option<String> {
    if typo_chars.len() < FUSED_FUZZY_MIN_LEN - 1 {
        return None;
    }
    let mut best: Option<(f32, &str)> = None;
    for &(fused, split) in FUSED_COMPOUNDS {
        if fused.len() < FUSED_FUZZY_MIN_LEN {
            continue;
        }
        let fused_chars: Vec<char> = fused.chars().collect();
        let cost = edit_cost(typo_chars, &fused_chars);
        if cost <= FUSED_FUZZY_MAX_COST && best.is_none_or(|(prev, _)| cost < prev) {
            best = Some((cost, split));
        }
    }
    best.map(|(_, split)| split.to_owned())
}

/// Verbs whose past tense is not `-ed`. A typo such as `puted`, `flyed` or
/// `sitted` is the regular ending on one of them, and the regular word it
/// resembles (`putted`, `flied`, `sited`) is not what the writer meant.
const IRREGULAR_VERBS: [&str; 62] = [
    "bring", "buy", "catch", "choose", "come", "cut", "draw", "drink", "drive", "eat", "fall",
    "feel", "fight", "find", "fly", "forget", "freeze", "get", "give", "go", "grow", "hear",
    "hide", "hit", "hold", "keep", "know", "lead", "leave", "lose", "make", "meet", "pay", "put",
    "read", "ride", "ring", "rise", "run", "say", "see", "sell", "send", "set", "shake", "shoot",
    "sing", "sit", "sleep", "speak", "spend", "stand", "steal", "swim", "take", "teach", "tell",
    "think", "throw", "wake", "win", "write",
];

/// Whether `typo` is an irregular verb with a regular `-ed` on it.
fn irregular_past(typo: &str) -> bool {
    typo.strip_suffix("ed").is_some_and(|stem| {
        stem_variants(stem)
            .iter()
            .any(|variant| IRREGULAR_VERBS.contains(variant))
    })
}

/// Suffixes a regular form can carry. `-er` and `-ly` are left out: they are
/// as often a mistyped `-or`, `-ar` or `-le` as a suffix.
const SUFFIXES: [&str; 3] = ["ing", "ed", "s"];

/// A typo made of a known word and a suffix (`runned`, `writed`, `childrens`)
/// is a wrong inflection of that word. Offer only a regular form of the word
/// (`stoped` → `stopped`) and, for a plural, the word itself. Sharing the
/// first letters and the suffix is not enough: `writhed` is not `writed`.
/// Anything else is another word (`runner`, `writhed`), so stay silent.
fn same_family(typo: &str, candidate: &str) -> bool {
    SUFFIXES.iter().all(|suffix| {
        let Some(stem) = typo.strip_suffix(suffix) else {
            return true;
        };
        let variants = stem_variants(stem);
        let known = variants
            .iter()
            .any(|variant| variant.chars().count() >= MIN_STEM && frequency(variant).is_some());
        !known
            || variants.iter().any(|variant| {
                (*suffix == "s" && candidate == *variant && !ends_in_consonant_y(variant))
                    || regular_forms(variant, suffix).any(|form| form == candidate)
            })
    })
}

/// `apology`, not `day`: a plural of the first is `-ies`, so `apologys` wants
/// `apologies`, not `apology`.
fn ends_in_consonant_y(word: &str) -> bool {
    let mut letters = word.chars().rev();
    letters.next() == Some('y') && letters.next().is_some_and(|letter| !is_vowel(letter))
}

/// The stem as typed, without a final `e` (`make` + `ing`), and without a
/// doubled final consonant (`run` + `n` + `ed`).
fn stem_variants(stem: &str) -> Vec<&str> {
    let mut variants = vec![stem];
    if let Some(shorter) = stem.strip_suffix('e') {
        variants.push(shorter);
    }
    let mut last_two = stem.chars().rev();
    if let (Some(a), Some(b)) = (last_two.next(), last_two.next())
        && a == b
    {
        variants.push(&stem[..stem.len() - a.len_utf8()]);
    }
    variants
}

/// The ways English attaches `suffix` to `word`: as it is (`walk` + `ed`),
/// with a doubled final letter (`stop` → `stopped`), without a final `e`
/// (`make` → `making`), `y` as `i` (`try` → `tried`, `tries`), and `-es`
/// (`box` → `boxes`). A plural may also take `'s` (`children's`).
fn regular_forms(word: &str, suffix: &str) -> impl Iterator<Item = String> {
    let mut forms = vec![format!("{word}{suffix}")];
    if let Some(last) = word.chars().last() {
        forms.push(format!("{word}{last}{suffix}"));
    }
    if let Some(shorter) = word.strip_suffix('e') {
        forms.push(format!("{shorter}{suffix}"));
    }
    if let Some(shorter) = word.strip_suffix('y') {
        forms.push(match suffix {
            "s" => format!("{shorter}ies"),
            "ing" => format!("{word}ing"),
            _ => format!("{shorter}i{suffix}"),
        });
    }
    if suffix == "s" {
        forms.push(format!("{word}es"));
        forms.push(format!("{word}'s"));
    }
    forms.into_iter()
}

/// Weighted Damerau-Levenshtein distance from a typo to a candidate.
///
/// Typos are not equally likely: a neighbouring key, a doubled or missing
/// double letter, a swapped pair and a confused vowel are cheaper than a
/// random edit, and the first and last letters are rarely wrong.
fn edit_cost(typo: &[char], word: &[char]) -> f32 {
    let (n, m) = (typo.len(), word.len());
    let mut d = vec![vec![0.0f32; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = (0..i).map(|k| delete(typo, k)).sum();
    }
    for j in 1..=m {
        d[0][j] = d[0][j - 1] + insert(typo, 0, word[j - 1]);
    }
    for i in 1..=n {
        for j in 1..=m {
            let mut best = (d[i - 1][j] + delete(typo, i - 1))
                .min(d[i][j - 1] + insert(typo, i, word[j - 1]))
                .min(d[i - 1][j - 1] + substitute(typo, i - 1, word[j - 1]));
            if i > 1 && j > 1 && typo[i - 1] == word[j - 2] && typo[i - 2] == word[j - 1] {
                best = best.min(d[i - 2][j - 2] + SWAP + if i == 2 { FIRST } else { 0.0 });
            }
            d[i][j] = best;
        }
    }
    d[n][m]
}

const SWAP: f32 = 0.4;
const FIRST: f32 = 0.3;
const LAST: f32 = 0.15;
/// Extra cost for replacing the first letter with a far-away one. It puts the
/// candidate past `MAX_COST`.
const FIRST_MISS: f32 = 0.5;

/// Extra cost for editing the first or last letter of the typo.
fn edge(typo: &[char], at: usize) -> f32 {
    if at == 0 {
        FIRST
    } else if at + 1 == typo.len() {
        LAST
    } else {
        0.0
    }
}

fn delete(typo: &[char], at: usize) -> f32 {
    let doubled = (at > 0 && typo[at - 1] == typo[at]) || typo.get(at + 1) == Some(&typo[at]);
    (if doubled { 0.5 } else { 1.0 }) + edge(typo, at)
}

/// Inserting `letter` before `typo[at]`.
fn insert(typo: &[char], at: usize, letter: char) -> f32 {
    let doubled = (at > 0 && typo[at - 1] == letter) || typo.get(at) == Some(&letter);
    let base = if letter == '\'' || doubled { 0.5 } else { 1.0 };
    base + if at == 0 {
        FIRST
    } else if at == typo.len() {
        LAST
    } else {
        0.0
    }
}

fn substitute(typo: &[char], at: usize, letter: char) -> f32 {
    let from = typo[at];
    if from == letter {
        return 0.0;
    }
    let close = neighbours(from, letter) || (is_vowel(from) && is_vowel(letter));
    let base = if close { 0.7 } else { 1.0 };
    // A first letter that is neither a neighbouring key nor a vowel is almost
    // never mistyped: `tounge` is not `lounge`.
    let wrong_start = if at == 0 && !close { FIRST_MISS } else { 0.0 };
    base + edge(typo, at) + wrong_start
}

fn is_vowel(letter: char) -> bool {
    matches!(letter, 'a' | 'e' | 'i' | 'o' | 'u')
}

const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// Keys next to each other on a QWERTY keyboard.
fn neighbours(a: char, b: char) -> bool {
    let position = |letter: char| {
        ROWS.iter().enumerate().find_map(|(row, keys)| {
            keys.find(letter)
                .map(|column| (row as f32, column as f32 + [0.0, 0.25, 0.75][row]))
        })
    };
    match (position(a), position(b)) {
        (Some((ra, ca)), Some((rb, cb))) => (ra - rb).abs() <= 1.0 && (ca - cb).abs() <= 1.0,
        _ => false,
    }
}
