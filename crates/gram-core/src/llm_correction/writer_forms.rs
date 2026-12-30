//! Puts back word forms that were already right as written but that an LLM likes to change:
//! Contractions, US/British spelling, agreement with a collective noun, deliberate repeats and chat casing.
//!
//! This edits the model's answer before the final diff, so a guarded word never hides a real fix
//! next to it. It reads only the original text, and it can only move the answer back towards it.

use super::{DiffOp, Token, char_similarity};

fn fold_quote(ch: char) -> char {
    match ch {
        '‘' | '’' => '\'',
        '“' | '”' => '"',
        _ => ch,
    }
}

/// Keep aligned marks even in mixed text. For new marks, infer each
/// style separately and only when the passage uses it consistently.
pub(crate) fn rewrite_quotes(original: &str, answer: String) -> String {
    let tokens = super::tokenize(original);
    let answer = keep_quotes(original, &tokens, answer);
    if !original.contains(['‘', '’', '“', '”']) || !answer.contains(['\'', '"']) {
        return answer;
    }
    let singles = original.contains(['‘', '’']) && !original.contains('\'');
    let doubles = original.contains(['“', '”']) && !original.contains('"');
    // Straight quotation marks around a word do not override the
    // writer’s choice of apostrophe inside a contraction.
    let in_word = |mark| {
        tokens
            .iter()
            .any(|token| token.is_word && token.text.contains(mark))
    };
    let contractions = in_word('’') && !in_word('\'');
    let mut opening = true;
    answer
        .char_indices()
        .map(|(i, ch)| {
            let mark = match (ch, opening) {
                ('\'', true) if singles => '‘',
                ('\'', false) if singles => '’',
                ('\'', _)
                    if contractions
                        && answer[..i].ends_with(char::is_alphanumeric)
                        && answer[i + 1..].starts_with(char::is_alphanumeric) =>
                {
                    '’'
                }
                ('"', true) if doubles => '“',
                ('"', false) if doubles => '”',
                _ => ch,
            };
            opening = mark.is_whitespace() || matches!(mark, '(' | '[' | '{' | '“' | '‘' | '—');
            mark
        })
        .collect()
}

/// Match tokens without regard to quote style. Only changed spans need
/// character alignment, so unrelated typos cannot use up its budget.
pub(super) fn keep_quotes(original: &str, tokens: &[Token<'_>], answer: String) -> String {
    let curly = ['‘', '’', '“', '”'];
    let straight = ['\'', '"'];
    if !(original.contains(curly) && answer.contains(straight)
        || original.contains(straight) && answer.contains(curly))
    {
        return answer;
    }

    // A space inserted before "I've" in ".i’ve been" can match the space
    // *after* "i’ve" and split the two apostrophes across different hunks.
    // Use content as anchors. Align the intervening whitespace with the
    // changed characters, retaining the answer's spacing and capitalization.
    let content = |t: &&Token<'_>| !t.text.starts_with(char::is_whitespace);
    let tokens: Vec<_> = tokens.iter().filter(content).collect();
    let proposed = super::tokenize(&answer);
    let proposed: Vec<_> = proposed.iter().filter(content).collect();
    let keys = |tokens: &[&Token<'_>]| {
        tokens
            .iter()
            .map(|t| t.text.chars().map(fold_quote).collect::<String>())
            .collect::<Vec<_>>()
    };
    let Some(ops) = super::myers_diff(&keys(&tokens), &keys(&proposed), super::MAX_DIFF_OPS) else {
        // Leave rejection to the normal token diff and drift guards.
        return answer;
    };
    let mut kept = String::with_capacity(answer.len());
    let (mut old, mut new) = (0, 0);
    for op in ops {
        if let DiffOp::Equal(i, j) = op {
            let left = &tokens[i];
            let right = &proposed[j];
            keep_changed_quotes(
                &mut kept,
                &original[old..left.range.start],
                &answer[new..right.range.start],
            );
            kept.push_str(left.text);
            old = left.range.end;
            new = right.range.end;
        }
    }
    keep_changed_quotes(&mut kept, &original[old..], &answer[new..]);
    kept
}

/// Restore only aligned marks. A newly inserted apostrophe has no style to
/// restore. If a change is too large to align, leave that change alone.
fn keep_changed_quotes(kept: &mut String, original: &str, answer: &str) {
    let marks = ['\'', '"', '‘', '’', '“', '”'];
    if !original.contains(marks) || !answer.contains(marks) {
        kept.push_str(answer);
        return;
    }
    let before: Vec<_> = original.chars().collect();
    let mut after: Vec<_> = answer.chars().collect();
    let left: Vec<_> = before.iter().copied().map(fold_quote).collect();
    let right: Vec<_> = after.iter().copied().map(fold_quote).collect();
    if let Some(ops) = super::myers_diff(&left, &right, super::MAX_DIFF_OPS) {
        for op in ops {
            if let DiffOp::Equal(old, new) = op {
                after[new] = before[old];
            }
        }
    }
    kept.extend(after);
}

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
const OUR_ENDINGS_WITHOUT_U: &str = "ous ious ary ific at ant is iz";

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
    today tomorrow tonight yesterday";

/// A new clause, and so a new subject, can start after these.
const CLAUSE_OPENERS: &str = "\
    although as because believe but feel felt guess hear heard hope how if knew know said saw say \
    see since so suppose that think though thought unless until when where whether while";

/// Nouns that end in `ing`, so `this morning the team are` is not read as `leading the team`.
const ING_NOUNS: &str = "\
    anything evening everything meeting morning nothing something spring thing training";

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

/// How a `not` is put right when its verb goes back.
enum Not {
    /// Back in front of this original word.
    Before(usize),
    /// Back behind this original word.
    After(usize),
    /// This word of the answer is an extra `not`.
    LeftOut(usize),
}

struct Word<'a> {
    token: usize,
    text: &'a str,
    /// Lower case, with a straight apostrophe.
    key: String,
    /// The word for it on the other side. Without one, the model removed or added this word.
    partner: Option<usize>,
}

struct Guard<'a> {
    original: &'a str,
    tokens: &'a [Token<'a>],
    words: Vec<Word<'a>>,
    answer: &'a [Token<'a>],
    answer_words: Vec<Word<'a>>,
    /// The last agreement change that was put back, so the rest of that sentence still agrees.
    kept: Option<(usize, Change)>,
    /// Original words that get back a `not` in front of them or behind them.
    not_before: Vec<usize>,
    not_after: Vec<usize>,
    /// Words of the model's answer to leave out.
    left_out: Vec<usize>,
}

/// The model's answer, with the writer's own forms put back.
pub(super) fn keep_writer_forms<'a>(
    original: &'a str,
    tokens: &'a [Token<'a>],
    answer: &'a [Token<'a>],
    ops: &[DiffOp],
) -> String {
    let mut guard = Guard {
        original,
        tokens,
        words: words(tokens),
        answer,
        answer_words: words(answer),
        kept: None,
        not_before: Vec::new(),
        not_after: Vec::new(),
        left_out: Vec::new(),
    };
    let in_chat = guard.pair_words(ops);
    let mut text = String::with_capacity(original.len());
    let mut next = 0;
    for token in answer {
        if !token.is_word {
            text.push_str(token.text);
            continue;
        }
        let word = guard.answer_word(next);
        if guard.left_out.contains(&next) {
            text.truncate(text.trim_end().len());
        } else if in_chat[next] {
            text.push_str(&word.to_lowercase());
        } else {
            text.push_str(&word);
        }
        next += 1;
    }
    text
}

fn words<'a>(tokens: &'a [Token<'a>]) -> Vec<Word<'a>> {
    tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.is_word)
        .map(|(index, token)| Word {
            token: index,
            text: token.text,
            key: key(token.text),
            partner: None,
        })
        .collect()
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
    /// Pairs up the words on both sides. Returns, for each word of the answer, whether it
    /// replaces text in a chat line.
    fn pair_words(&mut self, ops: &[DiffOp]) -> Vec<bool> {
        let mut in_chat = vec![false; self.answer_words.len()];
        let word_at = |words: &[Word<'_>], token| words.binary_search_by_key(&token, |w| w.token);
        let mut rest = ops;
        while let Some(first) = rest.first() {
            let length = match first {
                DiffOp::Equal(_, _) => 1,
                _ => changed_group(self.tokens, rest),
            };
            let (group, after) = rest.split_at(length);
            rest = after;
            let mut old = Vec::new();
            let mut new = Vec::new();
            for op in group {
                let (removed, added) = match *op {
                    DiffOp::Equal(index, answer_index) => (Some(index), Some(answer_index)),
                    DiffOp::Delete(index) => (Some(index), None),
                    DiffOp::Insert(answer_index) => (None, Some(answer_index)),
                };
                old.extend(removed.and_then(|token| word_at(&self.words, token).ok()));
                new.extend(added.and_then(|token| word_at(&self.answer_words, token).ok()));
            }
            for (old, new) in self.align(&old, &new) {
                self.words[old].partner = Some(new);
                self.answer_words[new].partner = Some(old);
            }
            if old.first().is_some_and(|&word| self.in_chat_line(word)) {
                new.iter().for_each(|&word| in_chat[word] = true);
            }
        }
        in_chat
    }

    /// What to write for this word of the answer.
    fn answer_word(&mut self, new: usize) -> String {
        let Some(old) = self.answer_words[new].partner else {
            return self.answer_words[new].text.to_owned();
        };
        let mut text = if self.key(old) == self.answer_words[new].key {
            self.with_repeats(old, new)
        } else {
            self.keep_word(old, new)
        };
        if self.not_before.contains(&old) {
            text.insert_str(0, "not ");
        }
        if self.not_after.contains(&old) {
            text.push_str(" not");
        }
        text
    }

    /// An unchanged word, with the copies next to it that the model removed.
    fn with_repeats(&self, word: usize, new: usize) -> String {
        let new = &self.answer_words[new];
        let removed = |copy: usize, next_to: usize| {
            copy < self.words.len()
                && self.words[copy].partner.is_none()
                && self.key(copy) == self.key(word)
                && self.repeated_on_purpose(copy)
                && {
                    let second = copy.max(next_to);
                    self.follows(second) || self.follows_comma(second)
                }
        };
        let mut first = word;
        while first > 0 && removed(first - 1, first) {
            first -= 1;
        }
        // A copy after an earlier kept one was already written there.
        if first > 0
            && first < word
            && self.key(first - 1) == self.key(word)
            && self.words[first - 1].partner.is_some()
            && (self.follows(first) || self.follows_comma(first))
        {
            first = word;
        }
        let mut last = word;
        while removed(last + 1, last) {
            last += 1;
        }
        let old = self.words[first].text;
        let mut text = if listed(CHAT_WORDS, &new.key) && !old.contains(char::is_uppercase) {
            old.to_owned()
        } else if first == last {
            new.text.to_owned()
        } else {
            capitalize_like(old, new.text)
        };
        for copy in first + 1..=last {
            text.push_str(self.gap(copy));
            text.push_str(self.words[copy].text);
        }
        text
    }

    /// Pairs the original words `old` with the model's words `new`, cheapest first.
    fn align(&self, old: &[usize], new: &[usize]) -> Vec<(usize, usize)> {
        const UNPAIRED: f64 = 0.75;
        let pair_cost = |old: usize, new: usize| {
            // Pair "I've" with "I" even when "have" shares more letters.
            if self.expands_contraction(old, new) {
                return 0.0;
            }
            let (old, new) = (self.key(old), &*self.answer_words[new].key);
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
                        paired[i][j] = costs[i + 1][j + 1] + pair_cost(old[i], new[j]);
                        (costs[i + 1][j].min(costs[i][j + 1]) + UNPAIRED).min(paired[i][j])
                    }
                };
            }
        }
        let mut pairs = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < old.len() && j < new.len() {
            if paired[i][j] <= costs[i][j] {
                pairs.push((old[i], new[j]));
                i += 1;
                j += 1;
            } else if costs[i + 1][j] <= costs[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        pairs
    }

    /// Only match a contraction's own expansion, never a different verb or
    /// a possessive. Positive contractions need a following word: "I know
    /// where they're" really does need "they are".
    fn expands_contraction(&self, old: usize, new: usize) -> bool {
        let Some((stem, ending)) = self.key(old).split_once('\'') else {
            return false;
        };
        let first = &self.answer_words[new];
        let Some(second) = self.answer_words.get(new + 1) else {
            return false;
        };
        if second.token != first.token + 2
            || !self.answer[first.token + 1]
                .text
                .chars()
                .all(|c| matches!(c, ' ' | '\t'))
        {
            return false;
        }
        let verb = second.key.as_str();
        if let Some(base) = self.key(old).strip_suffix("n't") {
            let expanded = match base {
                "ca" => "can",
                "wo" => "will",
                "is" | "are" | "was" | "were" | "do" | "does" | "did" | "have" | "has" | "had"
                | "could" | "would" | "should" | "must" => base,
                _ => return false,
            };
            return first.key == expanded && verb == "not";
        }
        first.key == stem
            && old + 1 < self.words.len()
            && self.follows(old + 1)
            && matches!(
                (stem, ending, verb),
                ("i", "m", "am")
                    | ("you" | "we" | "they", "re", "are")
                    | ("i" | "you" | "we" | "they", "ve", "have")
                    | (
                        "he" | "she" | "it" | "that" | "who" | "there",
                        "s",
                        "is" | "has"
                    )
                    | (
                        "i" | "you" | "he" | "she" | "it" | "we" | "they",
                        "ll",
                        "will"
                    )
                    | (
                        "i" | "you" | "he" | "she" | "it" | "we" | "they",
                        "d",
                        "had" | "would"
                    )
            )
    }

    /// What to write where the model changed the word `old` to `new`.
    fn keep_word(&mut self, old: usize, new: usize) -> String {
        let (word, changed) = (&self.words[old], &self.answer_words[new]);
        if word.key == "can't" && changed.key == "cannot" {
            return capitalize_like(word.text, changed.text);
        }
        if self.expands_contraction(old, new) && self.answer_words[new + 1].partner.is_none() {
            self.left_out.push(new + 1);
            return capitalize_like(word.text, changed.text);
        }
        if let Some(form) = in_writers_spelling(&word.key, &changed.key) {
            let form = if form == word.key { word.text } else { &form };
            return capitalize_like(form, changed.text);
        }
        let as_written = capitalize_like(word.text, changed.text);
        let model = changed.text.to_owned();
        let change_key = changed.key.clone();
        let negation = word.key.ends_with("n't") != change_key.ends_with("n't");
        // `are ... not` and `isn't`: the verb can only go back together with its `not`.
        if negation && self.other_half(old, new).is_none() {
            return model;
        }
        if !self.keeps_agreement(old, &change_key) {
            return model;
        }
        if negation {
            match self.other_half(old, new) {
                Some(Not::Before(word)) => self.not_before.push(word),
                Some(Not::After(word)) => self.not_after.push(word),
                Some(Not::LeftOut(word)) => self.left_out.push(word),
                None => {}
            }
        }
        as_written
    }

    /// Where the `not` goes if the verb `old` keeps its form and the model wrote `new`, which has
    /// an `n't` that `old` lacks, or lacks the one that `old` has.
    fn other_half(&self, old: usize, new: usize) -> Option<Not> {
        if self.key(old).ends_with("n't") {
            return (new + 1..self.answer_words.len())
                .take_while(|&word| {
                    let before = self.answer_words[word - 1].token;
                    let between = &self.answer[before + 1..self.answer_words[word].token];
                    between
                        .iter()
                        .all(|t| t.text.trim().is_empty() || t.text == ",")
                        && !between.iter().any(|token| token.text.contains('\n'))
                })
                .find(|&word| {
                    self.answer_words[word].partner.is_none()
                        && self.answer_words[word].key == "not"
                })
                .map(Not::LeftOut);
        }
        let not = (old + 1..self.words.len())
            .take_while(|&word| self.follows(word) || self.follows_comma(word))
            .find(|&word| self.words[word].partner.is_none() && self.key(word) == "not")?;
        let has_partner = |word: usize| self.words[word].partner.is_some();
        if not + 1 < self.words.len() && self.follows(not + 1) && has_partner(not + 1) {
            Some(Not::Before(not + 1))
        } else if self.follows(not) && has_partner(not - 1) {
            Some(Not::After(not - 1))
        } else {
            None
        }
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
            let agrees_with_kept = self
                .kept
                .is_some_and(|(kept, last)| last == change && self.same_sentence(kept, word));
            let refers_back = (old, new) != ("it", "they")
                && (agrees_with_kept
                    || (0..word)
                        .rev()
                        // Another noun in between may be what the pronoun stands for.
                        .take_while(|&w| self.same_sentence(w, word) && !self.is(w, DETERMINERS))
                        .any(|noun| self.is_collective(noun) && self.is_subject(noun, change)));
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
                // A model rarely turns a right `the team is` into `are`. Keep the singular only
                // where the noun clearly opens its clause, so `the fans of the team is` and
                // `the people leading the team is` can still be fixed.
                return self.is(before, CLAUSE_OPENERS)
                    || to_singular && !self.takes_an_object(before);
            }
            first -= 1;
        }
        to_singular
    }

    /// Whether the noun after this word is its object, so the verb agrees with something earlier:
    /// `the man leading the team are`, `the man who runs the team are`, `to run the team are`.
    fn takes_an_object(&self, word: usize) -> bool {
        if self.key(word).ends_with("ing") {
            return !self.is(word, ING_NOUNS);
        }
        if self.is_adverb(word) || !self.follows(word) {
            return false;
        }
        self.key(word - 1) == "to"
            || (word.saturating_sub(3)..word).any(|relative| {
                self.is(relative, RELATIVES)
                    && (relative + 1..=word).all(|between| self.follows(between))
            })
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
        // `they has` is wrong whatever `they` stands for.
        next > 0
            && (self.is(next - 1, "and but or")
                || change == Change::ToSingular && self.key(next - 1) == "they")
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
