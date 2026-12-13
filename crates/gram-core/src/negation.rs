//! Guards against adding, removing, or changing the kind of negation in automatic Corrections.

use std::ops::Range;

/// Apostrophe-less (and apostrophe-stripped) forms of English `n't` contractions.
const N_T_CONTRACTIONS_NO_APOS: &[&str] = &[
    "aint", "arent", "cant", "couldnt", "darent", "didnt", "doesnt", "dont", "hadnt", "hasnt",
    "havent", "isnt", "maynt", "mightnt", "mustnt", "neednt", "oughtnt", "shant", "shouldnt",
    "wasnt", "werent", "wont", "wouldnt",
];

/// Longer contractions (>= 5 chars, excluding `darent` which neighbors `parent`) where a single
/// OSA typo (e.g. `couldent`, `shouldent`, `wouldent`, `dosent`, `doesent`, `dosnt`, `havnt`)
/// uniquely identifies the contraction once real-word collisions are excluded.
const OSA_CONTRACTIONS: &[&str] = &[
    "couldnt", "didnt", "doesnt", "hadnt", "hasnt", "mightnt", "mustnt", "neednt", "oughtnt",
    "shouldnt", "werent", "wouldnt",
];

/// Contraction stems before `'t` when separated by space or `;` (`don t`, `don;t`).
const SPLIT_N_T_STEMS: &[&str] = &[
    "ain", "aren", "can", "couldn", "daren", "didn", "doesn", "don", "hadn", "hasn", "haven",
    "isn", "mayn", "mightn", "mustn", "needn", "oughtn", "shan", "shouldn", "wasn", "weren", "won",
    "wouldn",
];

/// Subordinate and relative clause openers that always separate clauses.
const SUBORDINATE_BOUNDARIES: &[&str] = &[
    "because", "although", "though", "unless", "until", "while", "whereas", "if", "when", "where",
    "whether", "that", "what", "who", "which",
];

/// Coordinating conjunctions: only a boundary when followed by something other than an adverb
/// (a new subject), so coordinated verbs (`cook or clean`, `go home and eat`) share the clause.
const COORDINATING_CONJUNCTIONS: &[&str] = &["and", "or", "nor", "but", "yet"];

const CLAUSE_ADVERBS: &[&str] = &[
    "also",
    "always",
    "even",
    "ever",
    "hardly",
    "just",
    "never",
    "not",
    "now",
    "often",
    "only",
    "really",
    "seldom",
    "simply",
    "sometimes",
    "soon",
    "still",
    "then",
    "usually",
];

const IRREGULAR_VERB_GROUPS: &[&[&str]] = &[
    &["be", "am", "is", "are", "was", "were", "been", "being"],
    &["do", "does", "did", "done", "doing"],
    &["have", "has", "had", "having"],
    &["go", "goes", "went", "gone", "going"],
    &["can", "could"],
    &["will", "would"],
    &["shall", "should"],
    &["may", "might"],
    &["become", "becomes", "became", "becoming"],
    &["begin", "begins", "began", "begun", "beginning"],
    &["bite", "bites", "bit", "bitten", "biting"],
    &["blow", "blows", "blew", "blown", "blowing"],
    &["break", "breaks", "broke", "broken", "breaking"],
    &["bring", "brings", "brought", "bringing"],
    &["build", "builds", "built", "building"],
    &["buy", "buys", "bought", "buying"],
    &["catch", "catches", "caught", "catching"],
    &["choose", "chooses", "chose", "chosen", "choosing"],
    &["come", "comes", "came", "coming"],
    &["draw", "draws", "drew", "drawn", "drawing"],
    &["drink", "drinks", "drank", "drunk", "drinking"],
    &["drive", "drives", "drove", "driven", "driving"],
    &["eat", "eats", "ate", "eaten", "eating"],
    &["fall", "falls", "fell", "fallen", "falling"],
    &["feel", "feels", "felt", "feeling"],
    &["find", "finds", "found", "finding"],
    &["fly", "flies", "flew", "flown", "flying"],
    &["forget", "forgets", "forgot", "forgotten", "forgetting"],
    &["freeze", "freezes", "froze", "frozen", "freezing"],
    &["get", "gets", "got", "gotten", "getting"],
    &["give", "gives", "gave", "given", "giving"],
    &["grow", "grows", "grew", "grown", "growing"],
    &["hear", "hears", "heard", "hearing"],
    &["hide", "hides", "hid", "hidden", "hiding"],
    &["hold", "holds", "held", "holding"],
    &["keep", "keeps", "kept", "keeping"],
    &["know", "knows", "knew", "known", "knowing"],
    &["lead", "leads", "led", "leading"],
    &["leave", "leaves", "left", "leaving"],
    &["lose", "loses", "lost", "losing"],
    &["make", "makes", "made", "making"],
    &["mean", "means", "meant", "meaning"],
    &["meet", "meets", "met", "meeting"],
    &["pay", "pays", "paid", "paying"],
    &["ride", "rides", "rode", "ridden", "riding"],
    &["rise", "rises", "rose", "risen", "rising"],
    &["run", "runs", "ran", "running"],
    &["say", "says", "said", "saying"],
    &["see", "sees", "saw", "seen", "seeing"],
    &["sell", "sells", "sold", "selling"],
    &["send", "sends", "sent", "sending"],
    &["shake", "shakes", "shook", "shaken", "shaking"],
    &["sing", "sings", "sang", "sung", "singing"],
    &["sit", "sits", "sat", "sitting"],
    &["sleep", "sleeps", "slept", "sleeping"],
    &["speak", "speaks", "spoke", "spoken", "speaking"],
    &["spend", "spends", "spent", "spending"],
    &["stand", "stands", "stood", "standing"],
    &["steal", "steals", "stole", "stolen", "stealing"],
    &["swim", "swims", "swam", "swum", "swimming"],
    &["take", "takes", "took", "taken", "taking"],
    &["teach", "teaches", "taught", "teaching"],
    &["tell", "tells", "told", "telling"],
    &["think", "thinks", "thought", "thinking"],
    &["throw", "throws", "threw", "thrown", "throwing"],
    &["understand", "understands", "understood", "understanding"],
    &["wake", "wakes", "woke", "woken", "waking"],
    &["wear", "wears", "wore", "worn", "wearing"],
    &["win", "wins", "won", "winning"],
    &["write", "writes", "wrote", "written", "writing"],
];

#[derive(Default, PartialEq, Eq)]
struct NegationProfile {
    not: u16,
    never: u16,
    no: u16,
    nor: u16,
    neither: u16,
    none: u16,
    nothing: u16,
    nobody: u16,
    without: u16,
    hardly: u16,
    nowhere: u16,
}

impl NegationProfile {
    fn of(text: &str) -> Self {
        let mut profile = Self::default();
        let tokens = word_tokens(text);
        let mut i = 0;
        while i < tokens.len() {
            if i + 1 < tokens.len()
                && let Some(merged) = merge_split_negation(text, &tokens[i], &tokens[i + 1])
            {
                profile.record(&merged);
                i += 2;
                continue;
            }
            profile.record(tokens[i].text);
            i += 1;
        }
        profile
    }

    fn record(&mut self, raw: &str) {
        let normalized = normalize_for_negation(raw);
        let no_apos = normalized.replace('\'', "");
        if normalized == "not"
            || normalized.ends_with("n't")
            || N_T_CONTRACTIONS_NO_APOS.contains(&no_apos.as_str())
            || matches!(
                normalized.as_str(),
                "cannot"
                    | "canot"
                    | "cannott"
                    | "cannnot"
                    | "nto"
                    | "ont"
                    | "nott"
                    | "noot"
                    | "nnot"
                    | "cannt"
                    | "cnat"
                    | "dotn"
                    | "dnt"
                    | "donnt"
                    | "dnot"
                    | "wasn"
                    | "wasent"
                    | "didint"
                    | "isint"
                    | "wernt"
                    | "arnt"
                    | "mustent"
                    | "needent"
                    | "mightent"
                    | "oughtent"
            )
            || (!normalized.contains('\'')
                && !is_contraction_real_word(&normalized)
                && (OSA_CONTRACTIONS
                    .iter()
                    .any(|word| osa_distance(&normalized, word) == 1)
                    || osa_distance(&normalized, "havent") == 1
                    || osa_distance(&normalized, "cannot") == 1))
        {
            self.not += 1;
        } else if normalized == "never"
            || (osa_distance(&normalized, "never") == 1
                && !matches!(
                    normalized.as_str(),
                    "ever" | "fever" | "lever" | "sever" | "newer" | "nerve" | "neve" | "nevers"
                ))
        {
            self.never += 1;
        } else if matches!(normalized.as_str(), "no" | "noone") {
            self.no += 1;
        } else if normalized == "nor" {
            self.nor += 1;
        } else if normalized == "neither"
            || (osa_distance(&normalized, "neither") == 1
                && !matches!(normalized.as_str(), "either" | "nether" | "tether"))
        {
            self.neither += 1;
        } else if normalized == "none" {
            self.none += 1;
        } else if normalized == "nothing"
            || normalized == "nothin"
            || (osa_distance(&normalized, "nothing") == 1
                && !matches!(
                    normalized.as_str(),
                    "noting" | "notching" | "northing" | "nothings"
                ))
        {
            self.nothing += 1;
        } else if normalized == "nobody"
            || (osa_distance(&normalized, "nobody") == 1 && normalized != "nobby")
        {
            self.nobody += 1;
        } else if normalized == "without" || osa_distance(&normalized, "without") == 1 {
            self.without += 1;
        } else if normalized == "hardly"
            || (osa_distance(&normalized, "hardly") == 1
                && !matches!(normalized.as_str(), "hardy" | "hardily"))
        {
            self.hardly += 1;
        } else if normalized == "nowhere" || osa_distance(&normalized, "nowhere") == 1 {
            self.nowhere += 1;
        }
    }
}

fn is_contraction_real_word(word: &str) -> bool {
    matches!(
        word,
        "couldst"
            | "didst"
            | "dint"
            | "doest"
            | "hadst"
            | "hast"
            | "haunt"
            | "haven"
            | "havens"
            | "shouldst"
            | "wouldst"
            | "cannon"
            | "carnot"
    )
}

/// True if replacing `full_text[range]` with `replacement` adds, removes, or swaps a negation
/// within the surrounding whitespace-delimited token span.
pub(crate) fn flips_negation(full_text: &str, range: &Range<usize>, replacement: &str) -> bool {
    let Some(orig_slice) = full_text.get(range.clone()) else {
        return false;
    };
    let mut ctx_start = full_text[..range.start]
        .rfind(char::is_whitespace)
        .map_or(0, |idx| {
            idx + full_text[idx..].chars().next().map_or(0, char::len_utf8)
        });
    let mut ctx_end = full_text[range.end..]
        .find(char::is_whitespace)
        .map_or(full_text.len(), |off| range.end + off);

    // Include an adjacent `with` when the edit touches `out` (`I came with out a coat.` -> `with`).
    if word_tokens(&full_text[ctx_start..ctx_end])
        .first()
        .is_some_and(|tok| tok.text.eq_ignore_ascii_case("out"))
        && let Some(prev_end) = full_text[..ctx_start].strip_suffix(' ')
    {
        let prev_start = prev_end.rfind(char::is_whitespace).map_or(0, |idx| {
            idx + prev_end[idx..].chars().next().map_or(0, char::len_utf8)
        });
        if prev_end[prev_start..].eq_ignore_ascii_case("with") {
            ctx_start = prev_start;
        }
    }
    if word_tokens(&full_text[ctx_start..ctx_end])
        .last()
        .is_some_and(|tok| tok.text.eq_ignore_ascii_case("with"))
        && let Some(after_space) = full_text[ctx_end..].strip_prefix(' ')
    {
        let next_len = after_space
            .find(char::is_whitespace)
            .unwrap_or(after_space.len());
        if after_space[..next_len].eq_ignore_ascii_case("out") {
            ctx_end += 1 + next_len;
        }
    }

    let orig_ctx = &full_text[ctx_start..ctx_end];
    let mut repl_ctx = String::with_capacity(orig_ctx.len() + replacement.len());
    repl_ctx.push_str(&full_text[ctx_start..range.start]);
    repl_ctx.push_str(replacement);
    repl_ctx.push_str(&full_text[range.end..ctx_end]);

    if is_allowed_compound_or_correlative(full_text, range, orig_slice, replacement, orig_ctx) {
        return false;
    }
    if is_preposition_typo_fix(orig_ctx, &repl_ctx) {
        return false;
    }

    NegationProfile::of(orig_ctx) != NegationProfile::of(&repl_ctx)
}

/// True when `edit` is a verb-form change (inflection or irregular tense/agreement) rather than a
/// spelling fix or noun/adjective edit. Used to drop verb re-inflections in the same clause as a
/// refused negation edit (e.g. `She don't never go home.` -> `She never goes home.` and
/// `She don't ever go home.` -> `She never goes home.` must not leave `goes`).
pub(crate) fn is_verb_form_edit(orig: &str, repl: &str) -> bool {
    let orig_tokens = word_tokens(orig);
    let repl_tokens = word_tokens(repl);
    if orig_tokens.is_empty()
        || repl_tokens.is_empty()
        || orig_tokens.len() > 2
        || repl_tokens.len() > 2
    {
        return false;
    }
    // Dropping a distinct word in a 2->1 hunk (e.g. `like writting` -> `writing` or
    // `ever go` -> `goes` after Myers splits `don't like` -> `likes`) leaves broken grammar.
    if orig_tokens.len() == 2
        && repl_tokens.len() == 1
        && !orig_tokens[0]
            .text
            .eq_ignore_ascii_case(orig_tokens[1].text)
    {
        return true;
    }
    let a = orig_tokens.last().unwrap().text.to_lowercase();
    let b = repl_tokens.last().unwrap().text.to_lowercase();
    if a == b {
        return false;
    }
    if IRREGULAR_VERB_GROUPS
        .iter()
        .any(|group| group.contains(&a.as_str()) && group.contains(&b.as_str()))
    {
        return true;
    }
    let (form_a, stems_a) = verb_stems(&a);
    let (form_b, stems_b) = verb_stems(&b);
    if form_a == form_b {
        return false;
    }
    let whole_word_dist = osa_distance(&a, &b);
    stems_a.iter().any(|sa| {
        stems_b.iter().any(|sb| {
            sa == sb
                || (whole_word_dist > 1
                    && sa.chars().count().min(sb.chars().count()) >= 3
                    && osa_distance(sa, sb) <= 1)
        })
    })
}

/// True when two byte ranges share the same verbal clause. Coordinating conjunctions (`and`, `or`,
/// `nor`, `but`, `yet`) keep the clause open for coordinated verbs (`cook or clean`, `go home and
/// eat`) unless a non-adverb subject follows the conjunction (`but he do`).
pub(crate) fn same_clause(text: &str, a: &Range<usize>, b: &Range<usize>) -> bool {
    let start = a.end.min(b.end);
    let end = a.start.max(b.start);
    if start >= end {
        return true;
    }
    let Some(between) = text.get(start..end) else {
        return false;
    };
    if between
        .chars()
        .any(|c| matches!(c, '.' | '!' | '?' | ';' | ':' | '\n' | '\r' | '—'))
    {
        return false;
    }
    let mut after_coordinating = false;
    for tok in word_tokens(between) {
        let lower = tok.text.to_lowercase();
        if SUBORDINATE_BOUNDARIES.contains(&lower.as_str()) {
            return false;
        }
        if COORDINATING_CONJUNCTIONS.contains(&lower.as_str()) {
            after_coordinating = true;
            continue;
        }
        if after_coordinating && !is_clause_adverb(&lower) {
            return false;
        }
    }
    true
}

fn is_clause_adverb(word: &str) -> bool {
    CLAUSE_ADVERBS.contains(&word) || word.ends_with("ly")
}

fn is_allowed_compound_or_correlative(
    full_text: &str,
    range: &Range<usize>,
    orig_slice: &str,
    replacement: &str,
    orig_ctx: &str,
) -> bool {
    let orig_lower = orig_slice.trim().to_lowercase();
    let repl_lower = replacement.trim().to_lowercase();
    let whole_tokens = word_tokens(orig_ctx).len() == word_tokens(orig_slice).len();
    if whole_tokens
        && matches!(
            (orig_lower.as_str(), repl_lower.as_str()),
            ("with out", "without")
                | ("no where", "nowhere")
                | ("never the less", "nevertheless")
                | ("none the less", "nonetheless")
        )
    {
        return true;
    }
    // `Neither Ada or Bob` -> `Neither Ada nor Bob` preserves the clause's existing negation.
    if orig_lower == "or" && repl_lower == "nor" {
        let before = &full_text[..range.start];
        let clause_start = before
            .rfind(['.', '!', '?', ';', ':', '\n', '\r', '—'])
            .map_or(0, |i| i + 1);
        return word_tokens(&before[clause_start..])
            .into_iter()
            .any(|tok| tok.text.eq_ignore_ascii_case("neither"));
    }
    false
}

/// Allow `ont` -> `on`/`onto` and `nto` -> `into`/`onto` (including merged adjacent tokens like
/// `ont he` -> `on the`), while still refusing deletions or non-preposition replacements.
fn is_preposition_typo_fix(orig_ctx: &str, repl_ctx: &str) -> bool {
    let orig = word_tokens(orig_ctx);
    let repl = word_tokens(repl_ctx);
    if orig.len() != repl.len() || orig.is_empty() {
        return false;
    }
    let mut saw_prep = false;
    for (o, r) in orig.iter().zip(repl.iter()) {
        let ol = o.text.to_lowercase();
        let rl = r.text.to_lowercase();
        if matches!(
            (ol.as_str(), rl.as_str()),
            ("ont", "on" | "onto") | ("nto", "into" | "onto")
        ) {
            saw_prep = true;
        } else if NegationProfile::of(o.text) != NegationProfile::of(r.text) {
            return false;
        }
    }
    saw_prep
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VerbForm {
    Base,
    ThirdS,
    Past,
    Ing,
}

fn verb_stems(word: &str) -> (VerbForm, Vec<String>) {
    if let Some(stem) = word.strip_suffix("ies")
        && stem.len() >= 2
    {
        return (VerbForm::ThirdS, vec![format!("{stem}y")]);
    }
    if let Some(stem) = word.strip_suffix("ied")
        && stem.len() >= 2
    {
        return (VerbForm::Past, vec![format!("{stem}y")]);
    }
    if let Some(stem) = word.strip_suffix("es")
        && stem.len() >= 2
    {
        return (VerbForm::ThirdS, vec![stem.to_owned(), format!("{stem}e")]);
    }
    if let Some(stem) = word.strip_suffix('s')
        && stem.len() >= 2
        && !stem.ends_with('s')
    {
        return (VerbForm::ThirdS, vec![stem.to_owned()]);
    }
    if let Some(stem) = word.strip_suffix("ed")
        && stem.len() >= 2
    {
        let mut stems = vec![stem.to_owned(), format!("{stem}e")];
        if let Some(undoubled) = strip_doubled_tail(stem) {
            stems.push(undoubled);
        }
        return (VerbForm::Past, stems);
    }
    if let Some(stem) = word.strip_suffix("ing")
        && stem.len() >= 2
    {
        let mut stems = vec![stem.to_owned(), format!("{stem}e")];
        if let Some(undoubled) = strip_doubled_tail(stem) {
            stems.push(undoubled);
        }
        return (VerbForm::Ing, stems);
    }
    (VerbForm::Base, vec![word.to_owned()])
}

fn strip_doubled_tail(stem: &str) -> Option<String> {
    let mut chars = stem.chars();
    let last = chars.next_back()?;
    let prev = chars.next_back()?;
    (last == prev).then(|| stem[..stem.len() - last.len_utf8()].to_owned())
}

struct WordSpan<'a> {
    text: &'a str,
    range: Range<usize>,
}

fn is_apostrophe(ch: char) -> bool {
    matches!(ch, '\'' | '’' | '‘' | 'ʼ' | '´' | '`')
}

fn normalize_for_negation(raw: &str) -> String {
    let mut normalized = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_apostrophe(ch) {
            normalized.push('\'');
        } else {
            for lc in ch.to_lowercase() {
                normalized.push(lc);
            }
        }
    }
    for clitic in ["'s", "'ve", "'d", "'ll", "'re"] {
        if let Some(base) = normalized.strip_suffix(clitic)
            && !base.is_empty()
        {
            return base.to_owned();
        }
    }
    normalized
}

fn merge_split_negation(text: &str, a: &WordSpan<'_>, b: &WordSpan<'_>) -> Option<String> {
    let gap = &text[a.range.end..b.range.start];
    let after = &text[b.range.end..];
    if after.starts_with('-') {
        return None;
    }
    if a.text.eq_ignore_ascii_case("with") && b.text.eq_ignore_ascii_case("out") && gap == " " {
        return Some("without".to_owned());
    }
    if !b.text.eq_ignore_ascii_case("t") || !matches!(gap, " " | ";") {
        return None;
    }
    let stem = normalize_for_negation(a.text);
    SPLIT_N_T_STEMS
        .contains(&stem.as_str())
        .then(|| format!("{stem}'t"))
}

/// Iterate over word tokens (alphanumeric runs with internal apostrophe variants).
fn word_tokens(text: &str) -> Vec<WordSpan<'_>> {
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !ch.is_alphanumeric() {
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some(&(next_i, next_ch)) = chars.peek() {
            if next_ch.is_alphanumeric() {
                end = next_i + next_ch.len_utf8();
                chars.next();
            } else if is_apostrophe(next_ch) {
                let after_apos = &text[next_i + next_ch.len_utf8()..];
                if after_apos.chars().next().is_some_and(char::is_alphanumeric) {
                    end = next_i + next_ch.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        tokens.push(WordSpan {
            text: &text[start..end],
            range: start..end,
        });
    }
    tokens
}

fn osa_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev_prev = vec![0usize; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for i in 0..a.len() {
        curr[0] = i + 1;
        for j in 0..b.len() {
            let cost = usize::from(a[i] != b[j]);
            let mut best = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
            if i > 0 && j > 0 && a[i] == b[j - 1] && a[i - 1] == b[j] {
                best = best.min(prev_prev[j - 1] + 1);
            }
            curr[j + 1] = best;
        }
        std::mem::swap(&mut prev_prev, &mut prev);
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}
