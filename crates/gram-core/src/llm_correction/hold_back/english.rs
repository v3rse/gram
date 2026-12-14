//! What the hold-back rules must know about English. All words are in lower case.

/// Spoken short forms that people also write. The formal version is another tone, not a fix.
const CASUAL: &str = "\
    cos coz cuz dunno finna gimme gonna gotcha gotta hafta imma innit kinda lemme outta shoulda \
    sorta tryna wanna whatcha woulda coulda ya yall y'all";

/// Articles, pronouns, prepositions, conjunctions and auxiliary verbs. They hold a sentence
/// together, so taking one out is often the fix (`discuss about it`). Any other word says
/// something that the writer meant to say.
const GRAMMAR_WORDS: &str = "\
    a an the this that these those some any such i me my mine myself you your yours yourself he \
    him his himself she her hers herself it its itself we us our ours ourselves they them their \
    theirs themselves who whom whose which what am is are was were be been being do does did have \
    has had having will would can could shall should may might must about above across after \
    against along among around as at before behind below beneath beside between beyond by down \
    during for from in inside into near of off on onto out outside over past since through to \
    toward towards under until up upon with within and but or so than then if because while when \
    where there here";

/// Words that stand in for each other in a grammar fix but share few letters: forms of one word
/// (`go` and `went`), and small words that people choose wrongly (`in` and `at`). The irregular
/// verbs are all those with two forms that look unrelated.
const FAMILIES: &[&str] = &[
    "am are be been being is was were",
    "bear bearing bears bore borne",
    "bade bid bidden bidding bids",
    "bind binding binds bound",
    "break breaking breaks broke broken",
    "bring bringing brings brought",
    "bought buy buying buys",
    "catch catches catching caught",
    "came come comes coming",
    "dig digging digs dug",
    "did do does doing done",
    "ate eat eaten eating eats",
    "fight fighting fights fought",
    "find finding finds found",
    "flew flies flown fly flying",
    "freeze freezes freezing froze frozen",
    "get gets getting got gotten",
    "gave give given gives giving",
    "go goes going gone went",
    "grind grinding grinds ground",
    "had has have having of",
    "leave leaves leaving left",
    "lain lay lie lies lying",
    "light lighting lights lit",
    "made make makes making",
    "ridden ride rides riding rode",
    "rise risen rises rising rose",
    "ran run running runs",
    "saw see seeing seen sees",
    "seek seeking seeks sought",
    "sell selling sells sold",
    "shake shaken shakes shaking shook",
    "sat sit sits sitting",
    "speak speaking speaks spoke spoken",
    "spin spinning spins spun",
    "stand standing stands stood",
    "steal stealing steals stole stolen",
    "stricken strike strikes striking struck",
    "swear swearing swears swore sworn",
    "swam swim swimming swims swum",
    "take taken takes taking took",
    "taught teach teaches teaching",
    "tear tearing tears tore torn",
    "tell telling tells told",
    "think thinking thinks thought",
    "tread treading treads trod trodden",
    "wake wakes waking woke woken",
    "wear wearing wears wore worn",
    "weave weaves weaving wove woven",
    "win winning wins won",
    "wind winding winds wound",
    "best better good well",
    "bad badly worse worst",
    "people person persons",
    "few fewer less little many more most much",
    "i me mine my myself",
    "he him himself his",
    "her hers herself she",
    "it its itself",
    "our ours ourselves us we",
    "their theirs them themselves they",
    "that what which who whom whose",
    "a an any some that the these this those",
    "about above across after against along among around as at before behind below beneath beside \
     between beyond by down during for from in inside into near of off on onto out outside over \
     since through to toward towards under until up upon with within",
    "can could may might must shall should will would",
];

const NEGATIONS: &str = "\
    barely cannot hardly neither never no nobody none nor not nothing nowhere scarcely without";

/// Negative contractions without their apostrophe.
const BARE_NEGATIONS: &str = "\
    aint arent cant couldnt didnt doesnt dont hadnt hasnt havent isnt mustnt neednt shouldnt wasnt \
    werent wont wouldnt";

fn listed(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|item| item == word)
}

pub(super) fn is_casual(word: &str) -> bool {
    listed(CASUAL, word)
}

pub(super) fn is_grammar_word(word: &str) -> bool {
    listed(GRAMMAR_WORDS, word)
}

pub(super) fn same_family(old: &str, new: &str) -> bool {
    // `buyed` and `maked` are `buy` and `make` with the regular ending.
    let stems = [Some(old), old.strip_suffix("ed"), old.strip_suffix('d')];
    FAMILIES.iter().any(|family| {
        listed(family, new) && stems.iter().flatten().any(|stem| listed(family, stem))
    })
}

pub(super) fn is_negation(word: &str) -> bool {
    word.ends_with("n't") || listed(NEGATIONS, word) || listed(BARE_NEGATIONS, word)
}

/// `I`, `I'm` and the like, wherever they stand.
pub(super) fn is_always_capital(word: &str) -> bool {
    word.strip_prefix('I')
        .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}
