use std::{collections::HashSet, ops::Range, sync::LazyLock};

use pulldown_cmark::{Event, Options, Parser, Tag};
use regex::Regex;

use crate::text::WORD;

static STRUCTURED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i:(?:[a-z][a-z0-9+.-]*://|mailto:|www\.)[^\s<>"\x60]+)"#,
        r"|[\p{L}\p{M}\p{N}.!#$%&'*+/=?^_{}|~-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)+",
        r"|(?i:\b(?:[a-z0-9-]+\.)+[a-z]{2,}(?:/[^\s<>`]+)?)",
        r"|(?:[+#−-]?\p{Sc}?|\p{Sc}[+−-])\p{N}+(?:[.,:/−-]\p{N}+)*(?:[eE][+−-]?\p{N}+)?(?:%|\p{Sc})?",
        r"|\b[\p{L}\p{N}]+(?:_[\p{L}\p{N}]+)+\b",
        r"|\b[\p{L}_][\p{L}\p{N}_]*\([^\s()]*\)",
    ))
    .unwrap()
});

// Match independently so a handle or member access cannot hide an
// overlapping domain, path or call. Operators can border a call or type.
static IDENTIFIERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[@#$]\w+(?:[.-]\w+)*|\w*(?:(?:::|->)\w*)+").unwrap());

// An expansion can contain other expansions in its default value. Pair
// each closing brace with its own opener before merging protected spans.
fn parameter_expansions(text: &str) -> impl Iterator<Item = Range<usize>> {
    static DELIMITER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$\{|\\[\\}]|[}\r\n]").unwrap());
    let mut starts = Vec::new();
    DELIMITER.find_iter(text).filter_map(move |token| {
        match token.as_str() {
            "${" => starts.push(token.start()),
            "}" => return starts.pop().map(|start| start..token.end()),
            "\r" | "\n" => starts.clear(),
            _ => {} // Escaped backslash or brace.
        }
        None
    })
}

static SHELL_LITERALS: LazyLock<Regex> = LazyLock::new(|| {
    let path_start = r"(?:[a-zA-Z]:[/\\]|\\\\|(?:\.{1,2}|~)?/)";
    let component = r"(?:[\p{L}\p{M}\p{N}_.~@%+=-]|\\[[:punct:]\x20\t])+";
    let value = r#"(?:'[^'\r\n]*'|"(?:[^"\\\r\n]|\\[^\r\n])*"|\\[^\r\n]|\$\{[a-zA-Z_][a-zA-Z_0-9]*\}|[\p{L}\p{M}\p{N}_.~@%+/:$*-])"#;
    let assignment = format!(r"={value}(?:{value}|=)*");
    // A single slash between bare words is ambiguous (for example, "and/or").
    // Require another separator or a file extension for an unprefixed path.
    Regex::new(&format!(
        r#"(?mx)
        ^[\x20\t]*(?P<command>\$[\x20\t]+[a-zA-Z_./~][^\r\n]*) |
        (?:^|[\s(\[{{<,;:'"“‘])
        (?P<token>
            [a-zA-Z_][a-zA-Z_0-9]*\+?{assignment} |
            "{path_start}[^"\r\n]+" | '{path_start}[^'\r\n]+' |
            {path_start}{component}(?:[/\\]{component})*[/\\]? |
            {component}/{component}(?:/{component})+/?
                | {component}/{component}\.[\p{{L}}\p{{N}}]+ |
            --[a-zA-Z][a-zA-Z_0-9-]*(?:{assignment})?
        )"#
    ))
    .unwrap()
});

fn shell_literal_spans(text: &str) -> impl Iterator<Item = Range<usize>> {
    SHELL_LITERALS.captures_iter(text).map(|capture| {
        capture
            .name("token")
            .or_else(|| capture.name("command"))
            .expect("every match captures a shell literal")
            .range()
    })
}

static MARKERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]{0,3}(?:[#]{1,6}[ \t]+|>[ \t]*|[-+*][ \t]+|[0-9]+[.)][ \t]+)",
        r"|(?m)^[ \t]{0,3}\[[^\]\n]+\]:[^\n]*",
        r"|(?m)[ \t]+#+[ \t]*$",
        r"|\\[[:punct:]]|[`|*_~]|&(?:[a-zA-Z][a-zA-Z0-9]+|#[0-9]+|#x[0-9a-fA-F]+);",
    ))
    .unwrap()
});

/// A Dictionary entry as the matcher reads it: letters and digits, joined by single `'`, `’` or
/// `-`. Wider than `WORD`, so `teh2` is one token and is protected whole, not just its `teh`.
static ENTRY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{M}\p{N}]+(?:['’\-][\p{L}\p{M}\p{N}]+)*").unwrap());

/// Whether the Dictionary can protect this entry in full. Settings refuses anything else, so an
/// entry it accepts is never protected only in part.
pub fn is_protectable_word(entry: &str) -> bool {
    ENTRY
        .find(entry)
        .is_some_and(|found| found.range() == (0..entry.len()))
}

pub(crate) struct ProtectedText {
    /// All protected spans, including standalone sentence-initial TitleCase words.
    all: Vec<Range<usize>>,
    /// Hard-protected spans: URLs, emails, numbers, shell literals, code, Markdown, user Dictionary,
    /// embedded-object placeholders, mid-sentence capitalized tokens, CamelCase/ALLCAPS,
    /// and multi-word names.
    hard: Vec<Range<usize>>,
}

impl ProtectedText {
    pub(crate) fn new(text: &str, dictionary: &HashSet<String>) -> Self {
        let mut hard: Vec<_> = STRUCTURED
            .find_iter(text)
            .map(|item| item.range())
            .collect();
        hard.extend(IDENTIFIERS.find_iter(text).map(|item| item.range()));
        hard.extend(parameter_expansions(text));
        hard.extend(shell_literal_spans(text));
        hard.extend(MARKERS.find_iter(text).map(|marker| marker.range()));
        hard.extend(
            text.match_indices('\u{fffc}')
                .map(|(start, placeholder)| start..start + placeholder.len()),
        );
        hard.extend(
            Parser::new_ext(
                text,
                Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS,
            )
            .into_offset_iter()
            .filter_map(|(event, range)| match event {
                Event::Code(_)
                | Event::Html(_)
                | Event::InlineHtml(_)
                | Event::TaskListMarker(_)
                | Event::HardBreak
                | Event::Rule
                | Event::Start(
                    Tag::CodeBlock(_)
                    | Tag::Link { .. }
                    | Tag::Image { .. }
                    | Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Table(_),
                ) => Some(range),
                _ => None,
            }),
        );

        for token in ENTRY.find_iter(text) {
            if dictionary.contains(&token.as_str().to_lowercase()) {
                hard.push(token.range());
            }
        }

        let words: Vec<_> = WORD.find_iter(text).collect();
        let mut soft_name_spans = Vec::new();
        let mut previous_name: Option<(usize, Range<usize>)> = None;
        let mut linked_name = vec![false; words.len()];

        for (index, word) in words.iter().enumerate() {
            let value = word.as_str();
            if dictionary.contains(&value.to_lowercase()) {
                hard.push(word.range());
            }
            if likely_name(value) {
                if let Some((prev_index, previous)) = &previous_name
                    && name_separator(&text[previous.end..word.start()])
                {
                    hard.push(previous.end..word.start());
                    linked_name[*prev_index] = true;
                    linked_name[index] = true;
                }
                previous_name = Some((index, word.range()));
            } else if !name_particle(value) {
                previous_name = None;
            }
        }

        for (index, word) in words.iter().enumerate() {
            let value = word.as_str();
            if !likely_name(value) {
                continue;
            }
            if !linked_name[index] && is_standalone_sentence_start_titlecase(text, word.range()) {
                soft_name_spans.push(word.range());
            } else {
                hard.push(word.range());
            }
        }

        let mut all = hard.clone();
        all.extend(soft_name_spans);
        Self {
            all: merge_spans(all),
            hard: merge_spans(hard),
        }
    }

    pub(crate) fn touches(&self, edit: &Range<usize>) -> bool {
        spans_touch(&self.all, edit)
    }

    /// Whether one hard-protected span covers this gap and text on both sides of it.
    pub(crate) fn joins(&self, gap: &Range<usize>) -> bool {
        let i = self.hard.partition_point(|span| span.end <= gap.end);
        self.hard.get(i).is_some_and(|span| span.start < gap.start)
    }

    pub(crate) fn touches_hard(&self, edit: &Range<usize>) -> bool {
        spans_touch(&self.hard, edit)
    }
}

// A single slash between words is ambiguous in prose. Only guard the
// fragments when a selection hides the other side of the slash.
static SLASH_PAIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+/\w+").unwrap());

/// Fragments that lose their protection when the corrector sees only the selection.
/// Ranges are relative to the selection, just like edits in every streamed part.
pub(crate) struct SelectionEdges(Vec<Range<usize>>);

impl SelectionEdges {
    pub(crate) fn new(field: &str, selection: Range<usize>, dictionary: &HashSet<String>) -> Self {
        if selection.len() == field.len() {
            return Self(Vec::new());
        }
        let protected = ProtectedText::new(field, dictionary);
        let clipped = protected
            .hard
            .into_iter()
            // Include attached digits when deciding whether a selection cuts a token.
            .chain(ENTRY.find_iter(field).map(|word| word.range()))
            .chain(SLASH_PAIR.find_iter(field).map(|pair| pair.range()))
            .filter(|span| {
                (span.start < selection.start && selection.start < span.end)
                    || (span.start < selection.end && selection.end < span.end)
            })
            .map(|span| {
                span.start.saturating_sub(selection.start)
                    ..span.end.min(selection.end) - selection.start
            })
            .collect();
        Self(merge_spans(clipped))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn covers(&self, len: usize) -> bool {
        self.0.first() == Some(&(0..len))
    }

    pub(crate) fn touches(&self, edit: &Range<usize>) -> bool {
        spans_touch(&self.0, edit)
    }
}

fn merge_spans(mut spans: Vec<Range<usize>>) -> Vec<Range<usize>> {
    // Union spans so one binary search covers even nested Markdown and URLs.
    spans.sort_unstable_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in spans {
        if let Some(previous) = merged.last_mut()
            && range.start <= previous.end
        {
            previous.end = previous.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

fn spans_touch(spans: &[Range<usize>], edit: &Range<usize>) -> bool {
    if edit.is_empty() {
        let i = spans.partition_point(|span| span.end < edit.start);
        spans.get(i).is_some_and(|span| span.start <= edit.start)
    } else {
        let i = spans.partition_point(|span| span.end <= edit.start);
        spans.get(i).is_some_and(|span| span.start < edit.end)
    }
}

fn is_standalone_sentence_start_titlecase(text: &str, range: Range<usize>) -> bool {
    let word = &text[range.clone()];
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_alphabetic() && first.is_uppercase()) {
        return false;
    }
    let rest_len = chars
        .try_fold(0usize, |count, letter| {
            (letter.is_alphabetic() && letter.is_lowercase()).then_some(count + 1)
        })
        .unwrap_or(0);
    if rest_len < 1 {
        return false;
    }
    crate::english::is_sentence_start(text, range.start, false)
}

fn name_separator(gap: &str) -> bool {
    !gap.is_empty()
        && gap
            .split([' ', '\t'])
            .filter(|part| !part.is_empty())
            .all(name_particle)
}

fn name_particle(word: &str) -> bool {
    matches!(
        word,
        "al" | "bin"
            | "da"
            | "de"
            | "del"
            | "della"
            | "der"
            | "di"
            | "du"
            | "la"
            | "le"
            | "van"
            | "von"
    )
}

/// True if replacing `full_text[range]` with `replacement` introduces digits, Markdown/wrapper
/// syntax (`|`, `@`, backticks, emphasis, brackets, headings), URL prefixes (`://`, `www.`), or
/// structured literals (URLs, emails, domains, numbers, snake_case, calls) inside the surrounding
/// whitespace-delimited token span. Checking the surrounding token span prevents an LLM from
/// assembling domains/URLs/emails out of fragments (e.g. `evil` -> `evil.com`, `bob at acme.com`
/// -> `bob@acme.com`, `google` -> `https://google`).
pub(crate) fn introduces_protected_syntax(
    full_text: &str,
    range: &Range<usize>,
    replacement: &str,
) -> bool {
    let ctx_start = full_text[..range.start]
        .rfind(char::is_whitespace)
        .map_or(0, |idx| {
            idx + full_text[idx..].chars().next().map_or(0, char::len_utf8)
        });
    let ctx_end = full_text[range.end..]
        .find(char::is_whitespace)
        .map_or(full_text.len(), |off| range.end + off);
    let orig_ctx = &full_text[ctx_start..ctx_end];
    let repl_ctx = format!(
        "{}{}{}",
        &full_text[ctx_start..range.start],
        replacement,
        &full_text[range.end..ctx_end]
    );

    // Reject any newly introduced ASCII digits (e.g. `500` -> `500 000`, `them` -> `them 500`).
    let orig_digits = orig_ctx.bytes().filter(u8::is_ascii_digit).count();
    let repl_digits = repl_ctx.bytes().filter(u8::is_ascii_digit).count();
    if repl_digits > orig_digits {
        return true;
    }
    // Reject newly introduced Markdown / wrapper / email / table syntax and Unicode full-stop
    // lookalikes that can spoof domain separators (`evil。com`, `evil．com`).
    for ch in [
        '`', '*', '_', '~', '[', ']', '<', '>', '#', '|', '@', '。', '．', '｡', '\u{fffc}',
    ] {
        let orig_count = orig_ctx.chars().filter(|&c| c == ch).count();
        let repl_count = repl_ctx.chars().filter(|&c| c == ch).count();
        if repl_count > orig_count {
            return true;
        }
    }
    // Reject newly introduced URL scheme or `www.` prefixes even without a TLD
    // (e.g. `google` -> `https://google` or `www.google`).
    let orig_lower = orig_ctx.to_ascii_lowercase();
    let repl_lower = repl_ctx.to_ascii_lowercase();
    if (repl_lower.contains("://") && !orig_lower.contains("://"))
        || (repl_lower.contains("www.") && !orig_lower.contains("www."))
    {
        return true;
    }
    // Reject any newly introduced URL, email, domain (`evil.com`, `site.ru`), structured number,
    // or identifier formed by the replacement and its immediate neighbors.
    let orig_structured: HashSet<&str> =
        STRUCTURED.find_iter(orig_ctx).map(|m| m.as_str()).collect();
    STRUCTURED
        .find_iter(&repl_ctx)
        .any(|m| !orig_structured.contains(m.as_str()))
}

/// Byte spans in `candidate` matched by `STRUCTURED` whose text was not already a `STRUCTURED`
/// match in `original` (catches multi-hunk assembly such as `evil . com` -> `evil.com`).
pub(crate) fn newly_formed_structured_spans(original: &str, candidate: &str) -> Vec<Range<usize>> {
    let orig_structured: HashSet<&str> =
        STRUCTURED.find_iter(original).map(|m| m.as_str()).collect();
    STRUCTURED
        .find_iter(candidate)
        .filter(|m| !orig_structured.contains(m.as_str()))
        .map(|m| m.range())
        .collect()
}

fn likely_name(word: &str) -> bool {
    // Protect capitalized and internally capitalized tokens, including a name
    // at the beginning of a sentence. Common sentence starters are exempt.
    // This is deliberately broad: any other capitalised token (`I'm`, `It's`,
    // a sentence-initial `Yesterday`) counts as a name, so an insertion right
    // after it is dropped. That costs little on the corpus and protects real
    // names. Do not tighten it without re-running the composed corpus and the
    // Protected samples (docs/correction-benchmark.md).
    const PROOFBIRD_STARTERS: &str = concat!(
        "A An And Are As At But By Can Could Did Do Does For Had Has Have He Her Here His ",
        "However I If In Is It Its May My No Not Of On Or Our Please She So Some That The ",
        "Their Them Then There These They This Those To Was We Were What When Where Which ",
        "Who Why Will With Would Yes You Your",
    );
    word.chars().any(char::is_uppercase)
        && !PROOFBIRD_STARTERS.split(' ').any(|start| start == word)
}
