//! Guards against adding, removing, or changing the kind of negation in automatic Corrections.

use std::ops::Range;

/// Apostrophe-less (and apostrophe-stripped) forms of English `n't` contractions.
const N_T_CONTRACTIONS_NO_APOS: &[&str] = &[
    "aint", "arent", "cant", "couldnt", "darent", "didnt", "doesnt", "dont", "hadnt", "hasnt",
    "havent", "isnt", "maynt", "mightnt", "mustnt", "neednt", "oughtnt", "shant", "shouldnt",
    "wasnt", "werent", "wont", "wouldnt",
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
}

impl NegationProfile {
    fn of(text: &str) -> Self {
        let mut profile = Self::default();
        for token in word_tokens(text) {
            profile.record(token);
        }
        profile
    }

    fn record(&mut self, raw: &str) {
        let lower = raw.to_lowercase().replace('’', "'");
        let no_apos = lower.replace('\'', "");
        if lower == "not"
            || lower.ends_with("n't")
            || matches!(lower.as_str(), "cannot" | "canot" | "cannott" | "cannnot")
            || N_T_CONTRACTIONS_NO_APOS.contains(&no_apos.as_str())
        {
            self.not += 1;
        } else if matches!(lower.as_str(), "never" | "nevr" | "nevver" | "nevre") {
            self.never += 1;
        } else if matches!(lower.as_str(), "no" | "noone") {
            self.no += 1;
        } else if lower == "nor" {
            self.nor += 1;
        } else if matches!(lower.as_str(), "neither" | "niether" | "neiter" | "neithr") {
            self.neither += 1;
        } else if lower == "none" {
            self.none += 1;
        } else if matches!(
            lower.as_str(),
            "nothing" | "nothign" | "nothng" | "notihng" | "nothin"
        ) {
            self.nothing += 1;
        } else if matches!(lower.as_str(), "nobody" | "nobdy" | "noboyd" | "noobdy") {
            self.nobody += 1;
        } else if matches!(
            lower.as_str(),
            "without" | "wihtout" | "withot" | "withuot" | "witout"
        ) {
            self.without += 1;
        } else if matches!(lower.as_str(), "hardly" | "harldy" | "hardyl" | "hardyly") {
            self.hardly += 1;
        }
    }
}

/// True if replacing `full_text[range]` with `replacement` adds, removes, or swaps a negation
/// within the surrounding whitespace-delimited token span.
pub(crate) fn flips_negation(full_text: &str, range: &Range<usize>, replacement: &str) -> bool {
    if full_text.get(range.clone()).is_none() {
        return false;
    }
    let ctx_start = full_text[..range.start]
        .rfind(char::is_whitespace)
        .map_or(0, |idx| {
            idx + full_text[idx..].chars().next().map_or(0, char::len_utf8)
        });
    let ctx_end = full_text[range.end..]
        .find(char::is_whitespace)
        .map_or(full_text.len(), |off| range.end + off);

    let orig_ctx = &full_text[ctx_start..ctx_end];
    let mut repl_ctx = String::with_capacity(orig_ctx.len() + replacement.len());
    repl_ctx.push_str(&full_text[ctx_start..range.start]);
    repl_ctx.push_str(replacement);
    repl_ctx.push_str(&full_text[range.end..ctx_end]);

    NegationProfile::of(orig_ctx) != NegationProfile::of(&repl_ctx)
}

/// Iterate over word tokens (alphanumeric runs with internal `'` or `’`), matching `llm_correction`.
fn word_tokens(text: &str) -> Vec<&str> {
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
            } else if matches!(next_ch, '\'' | '’') {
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
        tokens.push(&text[start..end]);
    }
    tokens
}
