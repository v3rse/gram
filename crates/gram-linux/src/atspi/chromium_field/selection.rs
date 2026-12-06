//! Chromium reports a text selection in the wrong units after an emoji.
//!
//! Chromium keeps a node's text as UTF-16 and turns its offsets into characters for
//! AT-SPI. For `GetSelection` it does that twice: it converts the UTF-16 offsets to
//! characters, then reads the result as UTF-16 again and converts it once more.
//! `SetSelection`, the caret and every text read convert once, so they are right.
//!
//! So a selection after a character outside the Basic Multilingual Plane (an emoji, a
//! flag, a ZWJ sequence) is reported too early, by one for each UTF-16 surrogate pair
//! that the second conversion skips. When an offset lands inside a surrogate pair on the
//! second conversion, Chromium reports no offsets at all, while still counting one
//! selection. See `GetSelectionWithText` in Chromium's
//! `ui/accessibility/platform/ax_platform_node_auralinux.cc`.

use std::ops::Range;

use atspi_proxies::text::TextProxy;
use gram_core::platform::{PlatformError, PlatformResult};

use super::super::{read_range, text_selection};

/// What one Chromium text node reports as selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Selected {
    Nothing,
    /// Characters within the node, already corrected.
    Range(Range<usize>),
    /// The node has a selection, but Chromium cannot report where it is.
    Unreadable,
}

/// Read what `proxy`, a Chromium text node, has selected.
pub(super) async fn read(proxy: &TextProxy<'_>) -> PlatformResult<Selected> {
    let Some((a, b)) = text_selection(proxy).await? else {
        return Ok(Selected::Nothing);
    };
    let start = usize::try_from(a.min(b)).map_err(|_| PlatformError::Changed)?;
    let end = usize::try_from(a.max(b)).map_err(|_| PlatformError::Changed)?;
    // Chromium counts a selection only when it is not empty, so an empty one is
    // a selection it could not convert.
    if start == end {
        return Ok(Selected::Unreadable);
    }
    let prefix = read_range(proxy, 0..end).await?;
    if prefix.chars().count() != end {
        return Err(PlatformError::Changed);
    }
    Ok(Selected::Range(decode(&prefix, start..end)))
}

/// Correct a selection that Chromium reported as `reported`. `prefix` is the node's text
/// from its start up to `reported.end`.
///
/// Chromium's second conversion turned the real character offset, read as UTF-16, into
/// characters. So the real offset is the UTF-16 length of the text before the reported one.
fn decode(prefix: &str, reported: Range<usize>) -> Range<usize> {
    let start = prefix
        .chars()
        .take(reported.start)
        .map(char::len_utf16)
        .sum();
    start..prefix.encode_utf16().count()
}

/// The selection of one node, or `None` when it cannot be placed.
///
/// `requested` is the range gram itself last selected in this node. When Chromium cannot
/// report a selection, it is taken to be that range if the caret, which Chromium reports
/// correctly, sits at its end. The add-on still checks the selection's length and the
/// text around it before it commits.
pub(super) fn resolve(
    selected: Selected,
    caret: i32,
    requested: Option<&Range<usize>>,
) -> Option<Option<Range<usize>>> {
    match selected {
        Selected::Nothing => Some(None),
        Selected::Range(range) => Some(Some(range)),
        Selected::Unreadable => requested
            .filter(|range| usize::try_from(caret).ok() == Some(range.end))
            .map(|range| Some(range.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Chromium reports for a real character offset `offset` into `text`: the
    /// offset read as UTF-16 and converted to characters. `None` inside a surrogate pair.
    fn chromium_reports(text: &str, offset: usize) -> Option<usize> {
        let mut units = 0;
        for (chars, ch) in text.chars().enumerate() {
            if units == offset {
                return Some(chars);
            }
            units += ch.len_utf16();
            if units > offset {
                return None;
            }
        }
        (units == offset).then_some(text.chars().count())
    }

    fn reported(text: &str, range: &Range<usize>) -> Option<Range<usize>> {
        Some(chromium_reports(text, range.start)?..chromium_reports(text, range.end)?)
    }

    fn prefix(text: &str, chars: usize) -> String {
        text.chars().take(chars).collect()
    }

    const TEXTS: [&str; 6] = [
        "I love it 😀 teh end",
        "I love it 😀 teh 👩\u{200d}💻 dog 🇩🇪 and recieve it",
        "😀😀😀 teh 👋🏽 dog",
        "café naïve 𠀋 ￼ teh",
        "teh dog",
        "",
    ];

    #[test]
    fn a_selection_after_an_emoji_is_reported_one_character_early() {
        // "teh" is characters 12..15. Chromium reports 11..14.
        let text = "I love it 😀 teh end";
        assert_eq!(reported(text, &(12..15)), Some(11..14));
        assert_eq!(decode(&prefix(text, 14), 11..14), 12..15);
    }

    #[test]
    fn every_selection_chromium_can_report_is_corrected_exactly() {
        for text in TEXTS {
            let count = text.chars().count();
            for start in 0..=count {
                for end in start + 1..=count {
                    let Some(seen) = reported(text, &(start..end)) else {
                        continue;
                    };
                    assert_eq!(
                        decode(&prefix(text, seen.end), seen.clone()),
                        start..end,
                        "{text:?} {start}..{end} reported as {seen:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn some_selections_after_several_emoji_cannot_be_reported() {
        // Characters: 😀 0, 😀 1, 😀 2, space 3, "teh" 4..7. As UTF-16, 5 is inside the
        // third emoji, so the minimal edit of "teh" ("eh" at 5..7) cannot be read back.
        let text = "😀😀😀 teh 👋🏽 dog";
        assert_eq!(reported(text, &(5..7)), None);
        assert_eq!(reported(text, &(4..7)), Some(2..4));
    }

    #[test]
    fn an_unreadable_selection_is_gram_s_own_only_when_the_caret_is_at_its_end() {
        let own = 5..7;
        assert_eq!(
            resolve(Selected::Unreadable, 7, Some(&own)),
            Some(Some(5..7))
        );
        // The caret moved, gram selected nothing, or the user did: it cannot be placed.
        assert_eq!(resolve(Selected::Unreadable, 6, Some(&own)), None);
        assert_eq!(resolve(Selected::Unreadable, -1, Some(&own)), None);
        assert_eq!(resolve(Selected::Unreadable, 7, None), None);
        // A readable selection or none is taken as it is.
        assert_eq!(
            resolve(Selected::Range(1..3), 7, Some(&own)),
            Some(Some(1..3))
        );
        assert_eq!(resolve(Selected::Nothing, 7, Some(&own)), Some(None));
    }
}
