//! What the hold-back rules must know about English. All words are in lower case.

/// Spoken short forms that people also write. The formal version is another tone, not a fix.
const CASUAL: &str = "\
    cos coz cuz dunno finna gimme gonna gotcha gotta hafta imma innit kinda lemme outta shoulda \
    sorta tryna wanna whatcha woulda coulda ya yall y'all";

pub(super) fn is_casual(word: &str) -> bool {
    CASUAL.split_ascii_whitespace().any(|item| item == word)
}

/// `I`, `I'm` and the like, wherever they stand.
pub(super) fn is_always_capital(word: &str) -> bool {
    word.strip_prefix('I')
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['\'', '’']))
}
