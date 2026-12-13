//! Puts back word forms that were already right as written but that an LLM likes to change:
//! US/British spelling, agreement with a collective noun, deliberate repeats and chat casing.
//!
//! This edits the model's answer before the final diff, so a guarded word never hides a real fix
//! next to it. It reads only the original text, and it can only move the answer back towards it.

use super::{DiffOp, Token, char_similarity};

/// Spellings where US and British English differ in one word. Both forms may take `s`.
const SPELLINGS: &str = "\
    acknowledgement/acknowledgment ageing/aging aluminium/aluminum amongst/among analogue/analog \
    appal/appall artefact/artifact axe/ax burnt/burned calibre/caliber catalogue/catalog \
    catalogued/cataloged centilitre/centiliter centimetre/centimeter centre/center \
    centred/centered centring/centering cheque/check chequered/checkered cosier/cozier cosy/cozy \
    defence/defense defenceless/defenseless dialogue/dialog distil/distill doughnut/donut \
    draught/draft dreamt/dreamed enrol/enroll enrolment/enrollment epicentre/epicenter \
    fibre/fiber fulfil/fulfill fulfilment/fulfillment grey/gray greyer/grayer greyed/grayed \
    instalment/installment instil/instill jeweller/jeweler jewellery/jewelry judgement/judgment \
    kerb/curb kilometre/kilometer leant/leaned leapt/leaped learnt/learned licence/license \
    liquorice/licorice litre/liter lustre/luster manoeuvre/maneuver manoeuvred/maneuvered \
    manoeuvring/maneuvering marvellous/marvelous maths/math meagre/meager metre/meter \
    millilitre/milliliter millimetre/millimeter moustache/mustache mum/mom offence/offense \
    omelette/omelet practise/practice practised/practiced practising/practicing \
    pretence/pretense programme/program pyjamas/pajamas sabre/saber sceptre/scepter \
    skilful/skillful skilfully/skillfully smelt/smelled sombre/somber spectre/specter \
    spelt/spelled spilt/spilled spoilt/spoiled theatre/theater towards/toward tyre/tire \
    whilst/while wilful/willful woollen/woolen yoghurt/yogurt";

/// Spelling differences inside a longer word, whatever follows (`paediatrician`, `ploughed`).
const SPELLING_PARTS: &str = "\
    anaem/anem anaesth/anesth archaeolog/archeolog diarrhoea/diarrhea encyclopaed/encycloped \
    enquir/inquir foet/fet gynaecolog/gynecolog haemat/hemat haemo/hemo leukaem/leukem \
    mould/mold moult/molt oesophag/esophag oestrogen/estrogen orthopaed/orthoped \
    paediatr/pediatr plough/plow sceptic/skeptic sulph/sulf";

/// Words that end in `our` in British and `or` in US English.
const OUR_WORDS: &str = "\
    arb ard arm behavi cand clam col demean endeav fav ferv flav harb hon hum lab neighb od parl \
    ranc rig rum sav savi splend succ tum val vap vig";

/// After these endings both forms drop the `u` (`humorous`, `honorary`), so `humourous` is a typo.
const OUR_ENDINGS_WITHOUT_U: &str = "ous ious ary ific ation ant ist ise ize isi izi";

/// British English doubles the `l` before `-ed`, `-ing` and `-er`. US English does not.
const DOUBLED_L_WORDS: &str = "\
    bevel cancel channel chisel counsel dial duel equal fuel funnel initial label level libel \
    marvel model panel pencil quarrel rival shrivel signal snorkel spiral stencil swivel total \
    towel travel tunnel unravel";

const DOUBLED_L_ENDINGS: &str = "ed ing ings er ers or ors";

/// Endings of the `-ise`/`-ize` and `-yse`/`-yze` verbs, after the `s` or `z`.
const ISE_ENDINGS: &str = "e ed es er ers ing able ation ations ational";

/// The part before `is` or `iz` in words that have one spelling everywhere (`advise`, `prize`),
/// where a change between `s` and `z` is a real fix.
const ONE_FORM_BEFORE_ISE: &str = "\
    adv advert anyw appr appra ar ass ba bra bru caps chast circumc compr comprom conc cru dem \
    desp dev disgu downs enterpr exc exerc expert franch gu improv inc lia likew ma mala \
    merchand no otherw overs parad po porpo pr pra prec prem prom r ra repr res rev s se superv \
    surm surpr telev torto treat turquo unders ups v w";

/// Nouns for a group that take a singular or a plural verb. Plural-only nouns such as `police`
/// and `people` stay out, so `the police is` can still be fixed.
const COLLECTIVE_NOUNS: &str = "\
    army audience band board cabinet cast choir class club committee community company council \
    couple crew crowd department faculty family firm gang government group household jury \
    leadership majority management media minority navy opposition orchestra panel parliament \
    party population press public squad staff team union";

const VERB_FORMS: &str = "are/is were/was have/has do/does";

/// Common verbs that can follow a collective noun. A fixed list, because an `s` on an unknown word
/// may be a noun plural (`the team member are` → `members`).
const COMMON_VERBS: &str = "\
    agree argue believe come continue decide disagree expect feel get go hope keep know like \
    live lose love make meet need play prefer remain say see seem take think understand want win \
    work";

/// Plural and singular pronouns that can refer back to a collective noun.
const PRONOUN_FORMS: &str = "their/its they/it themselves/itself";

const DETERMINERS: &str = "the a an my our your his her their its this that";

/// With these, only the singular is right (`each team are` → `is`).
const SINGULAR_DETERMINERS: &str = "each every either neither one";

/// After one of these the noun is not the subject (`the members of the team is` → `are`).
/// Words that also open a clause (`before`, `since`) stay out.
const PREPOSITIONS: &str = "\
    about across against among at behind between by for from in inside into near of on over to \
    under with within without";

/// `most of the team are` agrees with the team, not with `most`.
const QUANTIFIERS: &str = "all half most much part rest some";

const RELATIVES: &str = "that which who";

const ADVERBS: &str = "\
    all also already always both just never not now often only soon still then therefore however \
    today";

/// A new clause, and so a new subject, can start after these.
const CLAUSE_OPENERS: &str = "\
    although as because believe but hope how if know said say since so that think though unless \
    until when where whether while";

const QUESTION_WORDS: &str = "how what when where who why";

/// Words after the noun in `are the team ready` that show the noun is the whole subject. After any
/// other word it may be part of a longer name (`are the team leader ready` → `is`).
const PREDICATES: &str = "\
    able available aware back done free going gone happy here late ok okay out ready sure there \
    up";

/// Words people double on purpose. Others (`the the`, `to to`) are typing slips.
const REPEATED_ON_PURPOSE: &str = "\
    big blah bye far ha haha had knock long never night no please really so super that very yeah \
    yes";

/// Doubled on purpose only after a question word and its subject (`what it is is a bug`).
const REPEATED_AFTER_QUESTION_WORD: &str = "are do does is was were";

/// Informal words that people write in lower case.
const CHAT_WORDS: &str = "\
    afaik brb btw cya fyi gg gtg haha hahaha hehe idc idk ikr imho imo irl lmao lmk lol nah nope \
    np nvm ok omg omw pls plz ppl rofl smh tbh thx ttyl tmrw u ur wdym wtf yeah yep yup";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    ToSingular,
    ToPlural,
}

struct Word<'a> {
    token: usize,
    text: &'a str,
    /// Lower case, with a straight apostrophe.
    key: String,
}

struct Guard<'a> {
    original: &'a str,
    tokens: &'a [Token<'a>],
    words: Vec<Word<'a>>,
    /// The last agreement change that was put back, so the rest of that sentence still agrees.
    kept: Option<(usize, Change)>,
}

/// The model's answer, with the writer's own forms put back.
pub(super) fn keep_writer_forms<'a>(
    original: &'a str,
    tokens: &'a [Token<'a>],
    answer: &[Token<'_>],
    ops: &[DiffOp],
) -> String {
    let words = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.is_word)
        .map(|(index, token)| Word {
            token: index,
            text: token.text,
            key: key(token.text),
        })
        .collect();
    let mut guard = Guard {
        original,
        tokens,
        words,
        kept: None,
    };
    let mut kept = String::with_capacity(original.len());
    let mut rest = ops;
    while let Some((first, after)) = rest.split_first() {
        if let DiffOp::Equal(index, _) = *first {
            kept.push_str(tokens[index].text);
            rest = after;
            continue;
        }
        let (changed, after) = rest.split_at(changed_group(tokens, rest));
        let mut old = Vec::new();
        let mut new = Vec::new();
        for op in changed {
            match *op {
                DiffOp::Equal(index, answer_index) => {
                    old.push(index);
                    new.push(&answer[answer_index]);
                }
                DiffOp::Delete(index) => old.push(index),
                DiffOp::Insert(index) => new.push(&answer[index]),
            }
        }
        kept.push_str(&guard.change(&old, &new));
        rest = after;
    }
    kept
}

/// How many of `ops`, which start with a change, belong together: changes with nothing but spaces
/// between them on one line. The token diff can split `that colour` → `color` at the space.
fn changed_group(tokens: &[Token<'_>], ops: &[DiffOp]) -> usize {
    let mut end = 0;
    for (at, op) in ops.iter().enumerate() {
        match *op {
            DiffOp::Equal(index, _)
                if !tokens[index]
                    .text
                    .chars()
                    .all(|c| c.is_whitespace() && c != '\n') =>
            {
                break;
            }
            DiffOp::Equal(_, _) => {}
            DiffOp::Delete(_) | DiffOp::Insert(_) => end = at + 1,
        }
    }
    end
}

fn listed(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|item| item == word)
}

fn pairs(list: &str) -> impl Iterator<Item = (&str, &str)> {
    list.split_ascii_whitespace()
        .filter_map(|pair| pair.split_once('/'))
}

fn key(text: &str) -> String {
    text.to_lowercase().replace('’', "'")
}

impl Guard<'_> {
    /// What replaces the original tokens `old`, given the model's tokens `new`.
    fn change(&mut self, old: &[usize], new: &[&Token<'_>]) -> String {
        let old_words: Vec<usize> = old
            .iter()
            .filter_map(|&token| self.words.binary_search_by_key(&token, |w| w.token).ok())
            .collect();
        let new_keys: Vec<String> = new
            .iter()
            .filter(|token| token.is_word)
            .map(|token| key(token.text))
            .collect();
        if new_keys.is_empty() {
            let tokens = old.iter().map(|&index| self.tokens[index].text);
            return if old_words.iter().any(|&word| self.repeated_on_purpose(word)) {
                tokens.collect()
            } else {
                new.iter().map(|token| token.text).collect()
            };
        }

        let chat = old_words
            .first()
            .is_some_and(|&word| self.in_chat_line(word));
        let pairs = self.align(&old_words, &new_keys);
        let mut pairs = pairs.into_iter().peekable();
        // The verb just put back lost or gained an `n't`, so the model's change to `not` goes too.
        let mut undo_not = false;
        let mut text = String::new();
        while let Some((Some(word), None)) = pairs.peek().copied() {
            pairs.next();
            if self.repeated_on_purpose(word) {
                text.push_str(self.words[word].text);
                text.push_str(self.space_before(word + 1));
            }
        }
        for token in new {
            if !token.is_word {
                text.push_str(token.text);
                continue;
            }
            let Some((partner, Some(index))) = pairs.next() else {
                continue;
            };
            let new_key = &new_keys[index];
            let word = match partner {
                Some(word) => {
                    let (kept, put_back) = self.keep_word(word, new_key, token.text);
                    undo_not =
                        put_back && self.key(word).ends_with("n't") != new_key.ends_with("n't");
                    kept
                }
                None if undo_not && new_key == "not" => {
                    text.truncate(text.trim_end().len());
                    String::new()
                }
                None => token.text.to_owned(),
            };
            text.push_str(&if chat { word.to_lowercase() } else { word });
            while let Some((Some(word), None)) = pairs.peek().copied() {
                pairs.next();
                if self.repeated_on_purpose(word) || undo_not && self.key(word) == "not" {
                    text.push_str(self.space_before(word));
                    text.push_str(self.words[word].text);
                }
            }
        }
        text
    }

    /// Pairs each original word with the model's word for it, cheapest first. A word without a
    /// partner was removed or added.
    fn align(&self, old: &[usize], new: &[String]) -> Vec<(Option<usize>, Option<usize>)> {
        const UNPAIRED: f64 = 0.75;
        let pair_cost = |word: usize, new: &str| {
            let old = self.key(word);
            if old == new {
                0.0
            } else if irregular_change(old, new).is_some()
                || pair_change(PRONOUN_FORMS, old, new).is_some()
            {
                0.2
            } else {
                // Spelling variants and typos share most letters, so they pair up here.
                1.5 - char_similarity(old, new)
            }
        };
        // `costs[i][j]` pairs up `old[i..]` and `new[j..]`.
        let mut costs = vec![vec![0.0; new.len() + 1]; old.len() + 1];
        let mut paired = costs.clone();
        for i in (0..=old.len()).rev() {
            for j in (0..=new.len()).rev() {
                costs[i][j] = match (i < old.len(), j < new.len()) {
                    (false, false) => 0.0,
                    (true, false) => costs[i + 1][j] + UNPAIRED,
                    (false, true) => costs[i][j + 1] + UNPAIRED,
                    (true, true) => {
                        paired[i][j] = costs[i + 1][j + 1] + pair_cost(old[i], &new[j]);
                        (costs[i + 1][j].min(costs[i][j + 1]) + UNPAIRED).min(paired[i][j])
                    }
                };
            }
        }
        let mut pairs = Vec::with_capacity(old.len() + new.len());
        let (mut i, mut j) = (0, 0);
        while i < old.len() || j < new.len() {
            if i < old.len() && j < new.len() && paired[i][j] <= costs[i][j] {
                pairs.push((Some(old[i]), Some(j)));
                i += 1;
                j += 1;
            } else if j == new.len() || i < old.len() && costs[i + 1][j] <= costs[i][j + 1] {
                pairs.push((Some(old[i]), None));
                i += 1;
            } else {
                pairs.push((None, Some(j)));
                j += 1;
            }
        }
        pairs
    }

    /// The word to use where the model wrote `new` for `word`, and whether that puts back its
    /// agreement with a collective noun.
    fn keep_word(&mut self, word: usize, new_key: &str, new: &str) -> (String, bool) {
        let old = &self.words[word];
        if old.key == new_key {
            let chat_word = listed(CHAT_WORDS, new_key) && !old.text.contains(char::is_uppercase);
            return (if chat_word { old.text } else { new }.to_owned(), false);
        }
        if let Some(form) = in_writers_spelling(&old.key, new_key) {
            let form = if form == old.key { old.text } else { &form };
            return (capitalize_like(form, new), false);
        }
        if self.keeps_agreement(word, new_key) {
            return (capitalize_like(self.words[word].text, new), true);
        }
        (new.to_owned(), false)
    }

    fn key(&self, word: usize) -> &str {
        &self.words[word].key
    }

    fn is(&self, word: usize, list: &str) -> bool {
        listed(list, self.key(word))
    }

    /// The text between this word and the one before it.
    fn gap(&self, word: usize) -> &str {
        let before = &self.tokens[self.words[word - 1].token].range;
        let this = &self.tokens[self.words[word].token].range;
        &self.original[before.end..this.start]
    }

    /// Whether only spaces separate this word from the one before it.
    fn follows(&self, word: usize) -> bool {
        word > 0 && self.gap(word).chars().all(|c| matches!(c, ' ' | '\t'))
    }

    fn follows_comma(&self, word: usize) -> bool {
        word > 0 && self.gap(word).trim_matches([' ', '\t']) == ","
    }

    /// What separates this word from the one before it, or a space if that is not a plain gap.
    fn space_before(&self, word: usize) -> &str {
        let plain = word < self.words.len() && (self.follows(word) || self.follows_comma(word));
        if plain { self.gap(word) } else { " " }
    }

    fn same_sentence(&self, from: usize, to: usize) -> bool {
        (from + 1..=to).all(|word| self.follows(word) || self.follows_comma(word))
    }

    fn repeated_on_purpose(&self, word: usize) -> bool {
        let pair_ends_at = |second: usize| {
            second > 0
                && second < self.words.len()
                && (self.follows(second) || self.follows_comma(second))
                && self.key(second - 1) == self.key(second)
        };
        let Some(second) = [word, word + 1].into_iter().find(|&w| pair_ends_at(w)) else {
            return false;
        };
        self.is(word, REPEATED_ON_PURPOSE)
            || self.is(word, REPEATED_AFTER_QUESTION_WORD)
                // At least one word, the subject, between the question word and the pair.
                && (second.saturating_sub(5)..second.saturating_sub(2))
                    .any(|w| self.is(w, QUESTION_WORDS) && self.same_sentence(w, second))
    }

    /// A line with no capital letters and at least one chat word.
    fn in_chat_line(&self, word: usize) -> bool {
        let at = self.tokens[self.words[word].token].range.start;
        let start = self.original[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = self.original[at..]
            .find('\n')
            .map_or(self.original.len(), |i| at + i);
        !self.original[start..end].contains(char::is_uppercase)
            && self.words.iter().any(|other| {
                let range = &self.tokens[other.token].range;
                start <= range.start && range.end <= end && listed(CHAT_WORDS, &other.key)
            })
    }

    /// Whether `new` only changes how `word` agrees with a collective noun.
    fn keeps_agreement(&mut self, word: usize, new: &str) -> bool {
        let old = self.key(word);
        if let Some(change) = pair_change(PRONOUN_FORMS, old, new) {
            let refers_back = (old, new) != ("it", "they")
                && (0..word).rev().any(|noun| {
                    self.is_collective(noun)
                        && self.same_sentence(noun, word)
                        && self.is_subject(noun, Change::ToSingular)
                });
            if refers_back {
                self.kept = Some((word, change));
            }
            return refers_back;
        }
        let Some(change) = verb_change(old, new) else {
            return false;
        };
        let keeps = self.follows_collective(word, change)
            || self.asks_about_collective(word)
            || self.continues_kept(word, change);
        if keeps {
            self.kept = Some((word, change));
        }
        keeps
    }

    fn is_collective(&self, word: usize) -> bool {
        self.is(word, COLLECTIVE_NOUNS)
    }

    fn is_adverb(&self, word: usize) -> bool {
        self.is(word, ADVERBS) || (self.key(word).ends_with("ly") && !self.is_collective(word))
    }

    fn is_verb(&self, word: usize) -> bool {
        let key = self.key(word);
        pairs(VERB_FORMS).any(|(plural, singular)| key == plural || key == singular)
            || COMMON_VERBS
                .split_ascii_whitespace()
                .any(|verb| key == verb || key == third_person(verb))
    }

    /// `the team are`, `the team still are`, `the team who are`, `the team of engineers are` and
    /// `the team, led by Ama, are`.
    fn follows_collective(&self, verb: usize, change: Change) -> bool {
        if self.follows_comma(verb) {
            return (verb.saturating_sub(10)..verb)
                .rev()
                .take_while(|&w| self.same_sentence(w, verb))
                .find(|&w| self.follows_comma(w))
                .is_some_and(|w| self.is_collective(w - 1) && self.is_subject(w - 1, change));
        }
        let mut next = verb;
        for _ in 0..3 {
            if self.follows(next) && (self.is_adverb(next - 1) || self.is(next - 1, RELATIVES)) {
                next -= 1;
            }
        }
        let linked = self.follows(next) || (self.follows_comma(next) && self.is(next, RELATIVES));
        if !linked {
            return false;
        }
        if self.is_collective(next - 1) {
            return self.is_subject(next - 1, change);
        }
        for word in (next.saturating_sub(5)..next).rev() {
            if !self.follows(word) || self.is_verb(word) {
                return false;
            }
            if self.is(word, PREPOSITIONS) && self.is_collective(word - 1) {
                // `a couple of people is` → `are` is a real fix.
                return self.key(word - 1) != "couple" && self.is_subject(word - 1, change);
            }
        }
        false
    }

    /// Whether the collective noun is what the verb agrees with.
    fn is_subject(&self, noun: usize, change: Change) -> bool {
        let to_singular = change == Change::ToSingular;
        let mut first = noun;
        for _ in 0..4 {
            if !self.follows(first) {
                return true;
            }
            let before = first - 1;
            if self.is(before, SINGULAR_DETERMINERS) {
                return false;
            }
            if self.is(before, PREPOSITIONS) {
                return to_singular
                    && self.key(before) == "of"
                    && self.follows(before)
                    && self.is(before - 1, QUANTIFIERS);
            }
            if self.key(before) == "and" {
                // `Ama and the team is` → `are` is a real fix.
                return to_singular;
            }
            if self.is(first, DETERMINERS) {
                if self.follows(before) && self.key(before - 1) == "who" {
                    // `the man who runs the team are` → `is` is a real fix.
                    return false;
                }
                // A model rarely turns a right `the team is` into `are`. Keep the singular only
                // where the noun clearly opens its clause, so `the fans of the team is` and
                // `the people leading the team is` can still be fixed.
                return to_singular || self.is(before, CLAUSE_OPENERS);
            }
            first -= 1;
        }
        to_singular
    }

    /// `are the team ready?` and `how do the team feel?`.
    fn asks_about_collective(&self, verb: usize) -> bool {
        if self.follows(verb) && !self.is(verb - 1, QUESTION_WORDS) {
            return false;
        }
        for word in verb + 1..(verb + 5).min(self.words.len()) {
            // The noun phrase starts right after the verb (`do he like the team` → `does`).
            let first = word == verb + 1;
            if !self.follows(word)
                || first != self.is(word, DETERMINERS) && !self.is_collective(word)
                || self.is(word, PREPOSITIONS)
                || self.key(word) == "and"
                || self.is_verb(word)
            {
                return false;
            }
            if self.is_collective(word) {
                let next = word + 1;
                return next == self.words.len()
                    || !self.follows(next)
                    || self.is(next, PREDICATES)
                    || self.is(next, PREPOSITIONS)
                    || self.is_adverb(next)
                    || self.is_verb(next)
                    || self.key(next).ends_with("ing")
                    || self.key(next).ends_with("ed");
            }
        }
        false
    }

    /// A later verb with the same subject: `the team are late and are sorry`.
    fn continues_kept(&self, verb: usize, change: Change) -> bool {
        let Some((kept, kept_change)) = self.kept else {
            return false;
        };
        if kept_change != change || kept >= verb || !self.same_sentence(kept, verb) {
            return false;
        }
        let mut next = verb;
        while self.follows(next) && self.is_adverb(next - 1) {
            next -= 1;
        }
        self.follows_comma(next)
            || self.is(next - 1, RELATIVES)
            || self.is(next - 1, "and but or they")
    }
}

/// Capitalizes the first letter of `text` if `like` starts with a capital.
fn capitalize_like(text: &str, like: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) if like.starts_with(char::is_uppercase) => {
            first.to_uppercase().chain(letters).collect()
        }
        _ => text.to_owned(),
    }
}

fn pair_change(forms: &str, old: &str, new: &str) -> Option<Change> {
    pairs(forms).find_map(|(plural, singular)| {
        if (old, new) == (plural, singular) {
            Some(Change::ToSingular)
        } else if (old, new) == (singular, plural) {
            Some(Change::ToPlural)
        } else {
            None
        }
    })
}

fn irregular_change(old: &str, new: &str) -> Option<Change> {
    let old = old.strip_suffix("n't").unwrap_or(old);
    let new = new.strip_suffix("n't").unwrap_or(new);
    pair_change(VERB_FORMS, old, new)
}

fn verb_change(old: &str, new: &str) -> Option<Change> {
    irregular_change(old, new).or_else(|| {
        COMMON_VERBS
            .split_ascii_whitespace()
            .find_map(|verb| pair_change(&format!("{verb}/{}", third_person(verb)), old, new))
    })
}

fn third_person(verb: &str) -> String {
    let ending = if verb.ends_with('o') { "es" } else { "s" };
    format!("{verb}{ending}")
}

/// `new` in the spelling that `old` uses, if the two differ between US and British English.
/// Any other fix in `new` stays: `colour` → `colors` gives `colours`.
fn in_writers_spelling(old: &str, new: &str) -> Option<String> {
    // Every listed pair shares at least half its letters, and most words do not.
    if char_similarity(old, new) < 0.4 {
        return None;
    }
    let (old_word, _) = split_possessive(old);
    let (new_word, possessive) = split_possessive(new);
    let same = || {
        let swaps = |british: &str, american: &str| {
            (old_word, new_word) == (british, american)
                || (old_word, new_word) == (american, british)
        };
        let listed = pairs(SPELLINGS).any(|(british, american)| {
            swaps(british, american) || swaps(&format!("{british}s"), &format!("{american}s"))
        });
        let part = pairs(SPELLING_PARTS).any(|(british, american)| {
            old_word.replacen(british, american, 1) == new_word && old_word.contains(british)
                || new_word.replacen(british, american, 1) == old_word && new_word.contains(british)
        });
        let doubled = DOUBLED_L_WORDS.split_ascii_whitespace().any(|stem| {
            DOUBLED_L_ENDINGS
                .split_ascii_whitespace()
                .any(|end| swaps(&format!("{stem}l{end}"), &format!("{stem}{end}")))
        });
        listed || part || doubled
    };
    let word = if same() {
        old_word.to_owned()
    } else {
        our_spelling(old_word, new_word).or_else(|| ise_spelling(old_word, new_word))?
    };
    Some(format!("{word}{possessive}"))
}

fn split_possessive(word: &str) -> (&str, &str) {
    word.split_at(word.strip_suffix("'s").map_or(word.len(), str::len))
}

fn our_spelling(old: &str, new: &str) -> Option<String> {
    OUR_WORDS.split_ascii_whitespace().find_map(|stem| {
        let british = format!("{stem}our");
        let american = format!("{stem}or");
        for (writers, models) in [(&british, &american), (&american, &british)] {
            let (Some(at), Some(models_at)) = (old.find(writers), new.find(models)) else {
                continue;
            };
            let ending = &new[models_at + models.len()..];
            // The same word before the stem (`dis`, `un`), so `col` never matches by chance.
            if old[..at] == new[..models_at]
                && !OUR_ENDINGS_WITHOUT_U
                    .split_ascii_whitespace()
                    .any(|end| ending.starts_with(end))
            {
                return Some(format!("{}{writers}{ending}", &new[..models_at]));
            }
        }
        None
    })
}

fn ise_spelling(old: &str, new: &str) -> Option<String> {
    let (old_stem, old_letter, _) = split_ise(old)?;
    let (stem, letter, ending) = split_ise(new)?;
    let one_form = stem
        .strip_suffix('i')
        .is_some_and(|before| listed(ONE_FORM_BEFORE_ISE, before));
    (old_stem == stem && old_letter != letter && !one_form)
        .then(|| format!("{stem}{old_letter}{ending}"))
}

/// `organised` → (`organi`, 's', `ed`).
fn split_ise(word: &str) -> Option<(&str, char, &str)> {
    ISE_ENDINGS.split_ascii_whitespace().find_map(|end| {
        let rest = word.strip_suffix(end)?;
        let letter = rest
            .chars()
            .next_back()
            .filter(|c| matches!(c, 's' | 'z'))?;
        let stem = &rest[..rest.len() - 1];
        (stem.ends_with('i') || stem.ends_with("ly")).then_some((stem, letter, end))
    })
}
