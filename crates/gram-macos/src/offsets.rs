//! UTF-16 code unit offset conversions for macOS Accessibility (`CFRange` / `NSRange`).
//!
//! macOS Accessibility attributes (`AXSelectedTextRange`, `AXVisibleCharacterRange`,
//! `AXNumberOfCharacters`, `AXStringForRange`) count positions and lengths in UTF-16
//! code units (`NSString` / `CFString` indexing). Rust strings and `gram_core` snapshots
//! use UTF-8 byte offsets, while some callers also work with Unicode scalar (`char`)
//! offsets.

use std::{fmt, ops::Range};

use gram_core::platform::PlatformError;

/// Why a UTF-16, UTF-8 byte, or Unicode scalar offset could not be converted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffsetError {
    /// Offset falls past the end of the text.
    OutOfBounds,
    /// UTF-16 offset lands between the high and low surrogate of a non-BMP character.
    SplitSurrogate,
    /// UTF-8 byte offset does not lie on a `char` boundary.
    NotCharBoundary,
    /// A signed `CFIndex` location or length was negative.
    Negative,
    /// Computing an end offset or converting to `isize` overflowed.
    Overflow,
    /// Range start was greater than range end.
    Reversed,
}

impl fmt::Display for OffsetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::OutOfBounds => "offset out of bounds",
            Self::SplitSurrogate => "UTF-16 offset splits a surrogate pair",
            Self::NotCharBoundary => "UTF-8 byte offset is not on a character boundary",
            Self::Negative => "signed offset or length is negative",
            Self::Overflow => "offset calculation overflowed",
            Self::Reversed => "range start is greater than range end",
        };
        f.write_str(message)
    }
}

impl std::error::Error for OffsetError {}

impl From<OffsetError> for PlatformError {
    fn from(_: OffsetError) -> Self {
        Self::InvalidRange
    }
}

/// Number of UTF-16 code units in `text`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Convert a UTF-16 code unit offset in `text` to a UTF-8 byte offset.
pub fn utf16_to_byte(text: &str, utf16: usize) -> Result<usize, OffsetError> {
    let mut units = 0usize;
    for (byte, ch) in text.char_indices() {
        if utf16 == units {
            return Ok(byte);
        }
        let next = units + ch.len_utf16();
        if utf16 < next {
            return Err(OffsetError::SplitSurrogate);
        }
        units = next;
    }
    if utf16 == units {
        Ok(text.len())
    } else {
        Err(OffsetError::OutOfBounds)
    }
}

/// Convert a UTF-8 byte offset in `text` to a UTF-16 code unit offset.
pub fn byte_to_utf16(text: &str, byte: usize) -> Result<usize, OffsetError> {
    if byte > text.len() {
        return Err(OffsetError::OutOfBounds);
    }
    if !text.is_char_boundary(byte) {
        return Err(OffsetError::NotCharBoundary);
    }
    Ok(utf16_len(&text[..byte]))
}

/// Convert a UTF-16 code unit offset in `text` to a Unicode scalar (`char`) offset.
pub fn utf16_to_char(text: &str, utf16: usize) -> Result<usize, OffsetError> {
    let mut units = 0usize;
    let mut chars = 0usize;
    for ch in text.chars() {
        if utf16 == units {
            return Ok(chars);
        }
        let next = units + ch.len_utf16();
        if utf16 < next {
            return Err(OffsetError::SplitSurrogate);
        }
        units = next;
        chars += 1;
    }
    if utf16 == units {
        Ok(chars)
    } else {
        Err(OffsetError::OutOfBounds)
    }
}

/// Convert a Unicode scalar (`char`) offset in `text` to a UTF-16 code unit offset.
pub fn char_to_utf16(text: &str, char_offset: usize) -> Result<usize, OffsetError> {
    let mut units = 0usize;
    let mut chars = 0usize;
    for ch in text.chars() {
        if chars == char_offset {
            return Ok(units);
        }
        units += ch.len_utf16();
        chars += 1;
    }
    if chars == char_offset {
        Ok(units)
    } else {
        Err(OffsetError::OutOfBounds)
    }
}

/// Convert a UTF-16 code unit range in `text` to a UTF-8 byte range.
pub fn utf16_range_to_bytes(text: &str, range: Range<usize>) -> Result<Range<usize>, OffsetError> {
    if range.start > range.end {
        return Err(OffsetError::Reversed);
    }
    let start = utf16_to_byte(text, range.start)?;
    let end = utf16_to_byte(text, range.end)?;
    Ok(start..end)
}

/// Convert a UTF-8 byte range in `text` to a UTF-16 code unit range.
pub fn byte_range_to_utf16(text: &str, range: Range<usize>) -> Result<Range<usize>, OffsetError> {
    if range.start > range.end {
        return Err(OffsetError::Reversed);
    }
    let start = byte_to_utf16(text, range.start)?;
    let end = byte_to_utf16(text, range.end)?;
    Ok(start..end)
}

/// Convert a UTF-16 code unit range in `text` to a Unicode scalar (`char`) range.
pub fn utf16_range_to_chars(text: &str, range: Range<usize>) -> Result<Range<usize>, OffsetError> {
    if range.start > range.end {
        return Err(OffsetError::Reversed);
    }
    let start = utf16_to_char(text, range.start)?;
    let end = utf16_to_char(text, range.end)?;
    Ok(start..end)
}

/// Convert a Unicode scalar (`char`) range in `text` to a UTF-16 code unit range.
pub fn char_range_to_utf16(text: &str, range: Range<usize>) -> Result<Range<usize>, OffsetError> {
    if range.start > range.end {
        return Err(OffsetError::Reversed);
    }
    let start = char_to_utf16(text, range.start)?;
    let end = char_to_utf16(text, range.end)?;
    Ok(start..end)
}

/// Convert a signed `CFRange` (`location`, `length` in UTF-16 units) to a UTF-8 byte range.
pub fn cf_range_to_bytes(
    text: &str,
    location: isize,
    length: isize,
) -> Result<Range<usize>, OffsetError> {
    let start = usize::try_from(location).map_err(|_| OffsetError::Negative)?;
    let len = usize::try_from(length).map_err(|_| OffsetError::Negative)?;
    let _ = location.checked_add(length).ok_or(OffsetError::Overflow)?;
    let end = start.checked_add(len).ok_or(OffsetError::Overflow)?;
    utf16_range_to_bytes(text, start..end)
}

/// Convert a UTF-8 byte range to a signed `CFRange` (`location`, `length` in UTF-16 units).
pub fn bytes_to_cf_range(text: &str, range: Range<usize>) -> Result<(isize, isize), OffsetError> {
    let utf16 = byte_range_to_utf16(text, range)?;
    let location = isize::try_from(utf16.start).map_err(|_| OffsetError::Overflow)?;
    let length = isize::try_from(utf16.end - utf16.start).map_err(|_| OffsetError::Overflow)?;
    Ok((location, length))
}

/// Some web editors include paragraph separators in AXValue that do not
/// occupy a position in AXSelectedTextRange. Each gap records its byte
/// range in AXValue and its UTF-16 position in the shorter range string.
#[derive(Default)]
pub(crate) struct WebOffsets {
    gaps: Vec<(Range<usize>, usize)>,
}

impl WebOffsets {
    pub(crate) fn align(value: &str, range_text: &str) -> Result<Self, PlatformError> {
        let mut gaps = Vec::new();
        let mut raw = range_text.chars().peekable();
        let mut units = 0;
        for (byte, ch) in value.char_indices() {
            if raw.next_if_eq(&ch).is_some() {
                units += ch.len_utf16();
            } else if gram_core::platform::LINE_BREAKS.contains(&ch) {
                gaps.push((byte..byte + ch.len_utf8(), units));
            } else {
                return Err(PlatformError::Changed);
            }
        }
        if raw.next().is_some() {
            return Err(PlatformError::Changed);
        }
        Ok(Self { gaps })
    }

    /// Both offsets refer to the same point in the AXValue used to build this map.
    pub(crate) fn location(&self, byte: usize, units: isize) -> isize {
        units - self.gaps.partition_point(|(gap, _)| gap.start < byte) as isize
    }

    /// AXSelectedText can use the shorter AXStringForRange representation.
    /// Omit only the exact breaks already proven by the full-field probe.
    pub(crate) fn matches_range_text(&self, start: usize, expected: &str, selected: &str) -> bool {
        self.range_chars(start, expected).eq(selected.chars())
    }

    pub(crate) fn range_chars<'a>(
        &'a self,
        start: usize,
        expected: &'a str,
    ) -> impl Iterator<Item = char> + 'a {
        let first = self.gaps.partition_point(|(gap, _)| gap.start < start);
        let mut gaps = self.gaps[first..].iter().peekable();
        expected.char_indices().filter_map(move |(byte, ch)| {
            gaps.next_if(|(gap, _)| gap.start == start + byte)
                .is_none()
                .then_some(ch)
        })
    }

    /// The two sides of an omitted break have the same raw caret.
    pub(crate) fn ambiguous_caret(&self, byte: usize) -> bool {
        self.gaps
            .iter()
            .any(|(gap, _)| byte == gap.start || byte == gap.end)
    }

    pub(crate) fn selection_bytes(
        &self,
        value: &str,
        location: isize,
        length: isize,
    ) -> Result<Range<usize>, OffsetError> {
        let start = usize::try_from(location).map_err(|_| OffsetError::Negative)?;
        let end = usize::try_from(location.checked_add(length).ok_or(OffsetError::Overflow)?)
            .map_err(|_| OffsetError::Negative)?;
        if length < 0 {
            return Err(OffsetError::Negative);
        }
        // Exclude omitted separators just outside either edge of a selection.
        let left = self.gaps.partition_point(|&(_, raw)| raw <= start);
        let right = if length == 0 {
            left
        } else {
            self.gaps.partition_point(|&(_, raw)| raw < end)
        };
        utf16_range_to_bytes(value, start + left..end + right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_word_ends_before_an_omitted_signature_break() {
        let value = "😀 allday\n-- \nTeam";
        let map = WebOffsets::align(value, "😀 allday-- \nTeam").unwrap();
        let start = "😀 ".len();
        let end = start + "allday".len();
        assert_eq!(map.selection_bytes(value, 3, 6), Ok(start..end));
        assert_eq!(map.location(end, 9), map.location(end + 1, 10));
        assert!(map.ambiguous_caret(end));
        assert_eq!(map.selection_bytes(value, 9, 2), Ok(end + 1..end + 3));
    }

    #[test]
    fn omitted_separators_use_one_raw_position_and_both_utf8_edges() {
        for separator in ["\r\n", "\n\n", "\u{0085}", "\u{2028}", "\u{2029}"] {
            let text = format!("😀{separator}i’ve");
            let map = WebOffsets::align(&text, "😀i’ve").unwrap();
            let start = "😀".len() + separator.len();
            assert!(map.ambiguous_caret("😀".len()));
            assert!(map.ambiguous_caret(start));
            assert!(!map.ambiguous_caret(start + 1));
            assert_eq!(map.selection_bytes(&text, 2, 1), Ok(start..start + 1));
            assert!(map.matches_range_text(0, &text, "😀i’ve"));
        }
    }

    #[test]
    fn empty_string_allows_zero_and_rejects_past_end() {
        assert_eq!(utf16_len(""), 0);
        assert_eq!(utf16_to_byte("", 0), Ok(0));
        assert_eq!(byte_to_utf16("", 0), Ok(0));
        assert_eq!(utf16_to_char("", 0), Ok(0));
        assert_eq!(char_to_utf16("", 0), Ok(0));
        assert_eq!(cf_range_to_bytes("", 0, 0), Ok(0..0));
        assert_eq!(bytes_to_cf_range("", 0..0), Ok((0, 0)));

        assert_eq!(utf16_to_byte("", 1), Err(OffsetError::OutOfBounds));
        assert_eq!(byte_to_utf16("", 1), Err(OffsetError::OutOfBounds));
        assert_eq!(utf16_to_char("", 1), Err(OffsetError::OutOfBounds));
        assert_eq!(char_to_utf16("", 1), Err(OffsetError::OutOfBounds));
        assert_eq!(cf_range_to_bytes("", 0, 1), Err(OffsetError::OutOfBounds));
    }

    #[test]
    fn emoji_surrogate_pairs_count_two_utf16_units_and_reject_split_surrogates() {
        // "a😀b": 'a' (1B, 1u), '😀' (4B, 2u), 'b' (1B, 1u)
        let text = "a😀b";
        assert_eq!(utf16_len(text), 4);

        assert_eq!(utf16_to_byte(text, 0), Ok(0));
        assert_eq!(utf16_to_byte(text, 1), Ok(1));
        assert_eq!(utf16_to_byte(text, 2), Err(OffsetError::SplitSurrogate));
        assert_eq!(utf16_to_byte(text, 3), Ok(5));
        assert_eq!(utf16_to_byte(text, 4), Ok(6));
        assert_eq!(utf16_to_byte(text, 5), Err(OffsetError::OutOfBounds));

        assert_eq!(utf16_to_char(text, 0), Ok(0));
        assert_eq!(utf16_to_char(text, 1), Ok(1));
        assert_eq!(utf16_to_char(text, 2), Err(OffsetError::SplitSurrogate));
        assert_eq!(utf16_to_char(text, 3), Ok(2));
        assert_eq!(utf16_to_char(text, 4), Ok(3));

        assert_eq!(char_to_utf16(text, 0), Ok(0));
        assert_eq!(char_to_utf16(text, 1), Ok(1));
        assert_eq!(char_to_utf16(text, 2), Ok(3));
        assert_eq!(char_to_utf16(text, 3), Ok(4));
        assert_eq!(char_to_utf16(text, 4), Err(OffsetError::OutOfBounds));

        let selected = cf_range_to_bytes(text, 1, 2).unwrap();
        assert_eq!(&text[selected.clone()], "😀");
        assert_eq!(bytes_to_cf_range(text, selected), Ok((1, 2)));
        assert_eq!(
            cf_range_to_bytes(text, 1, 1),
            Err(OffsetError::SplitSurrogate)
        );
        assert_eq!(
            cf_range_to_bytes(text, 2, 1),
            Err(OffsetError::SplitSurrogate)
        );
    }

    #[test]
    fn zwj_and_flag_emoji_sequences_round_trip_at_scalar_boundaries() {
        // Family ZWJ: 4 astral emoji (2 UTF-16 units each = 8) + 3 ZWJ U+200D (1 each = 3) = 11 units, 7 chars
        let family = "👨‍👩‍👧‍👦";
        assert_eq!(family.chars().count(), 7);
        assert_eq!(utf16_len(family), 11);

        // Regional indicator flag 🇬🇧: 2 astral scalars = 4 UTF-16 units, 2 chars, 8 UTF-8 bytes
        let text = "hi 🇬🇧 👨‍👩‍👧‍👦 ok";
        let flag_start_byte = text.find("🇬🇧").unwrap();
        let flag_end_byte = flag_start_byte + "🇬🇧".len();
        let (loc, len) = bytes_to_cf_range(text, flag_start_byte..flag_end_byte).unwrap();
        assert_eq!((loc, len), (3, 4));
        assert_eq!(
            cf_range_to_bytes(text, loc, len),
            Ok(flag_start_byte..flag_end_byte)
        );
        assert_eq!(utf16_range_to_chars(text, 3..7), Ok(3..5));
        assert_eq!(char_range_to_utf16(text, 3..5), Ok(3..7));

        let ok_start_byte = text.find("ok").unwrap();
        let ok_utf16 = byte_to_utf16(text, ok_start_byte).unwrap();
        assert_eq!(ok_utf16, 3 + 4 + 1 + 11 + 1);
        assert_eq!(utf16_to_byte(text, ok_utf16), Ok(ok_start_byte));
    }

    #[test]
    fn combining_marks_preserve_exact_scalar_and_utf16_boundaries() {
        // Decomposed "cafe\u{0301}" (5 chars, 5 UTF-16 units, 6 UTF-8 bytes)
        // vs precomposed "caf\u{00e9}" (4 chars, 4 UTF-16 units, 5 UTF-8 bytes)
        let decomposed = "cafe\u{0301} teh";
        let precomposed = "caf\u{00e9} teh";

        assert_eq!(utf16_len(decomposed), 9);
        assert_eq!(utf16_len(precomposed), 8);

        // Select "teh" in both strings
        let d_range = cf_range_to_bytes(decomposed, 6, 3).unwrap();
        assert_eq!(&decomposed[d_range.clone()], "teh");
        assert_eq!(bytes_to_cf_range(decomposed, d_range), Ok((6, 3)));

        let p_range = cf_range_to_bytes(precomposed, 5, 3).unwrap();
        assert_eq!(&precomposed[p_range.clone()], "teh");
        assert_eq!(bytes_to_cf_range(precomposed, p_range), Ok((5, 3)));

        // Combining mark itself sits at UTF-16 offset 4..5, byte offset 4..6, char offset 4..5
        assert_eq!(utf16_range_to_bytes(decomposed, 4..5), Ok(4..6));
        assert_eq!(utf16_range_to_chars(decomposed, 4..5), Ok(4..5));
        assert_eq!(&decomposed[4..6], "\u{0301}");
        // Interior of UTF-8 combining mark byte sequence is rejected
        assert_eq!(
            byte_to_utf16(decomposed, 5),
            Err(OffsetError::NotCharBoundary)
        );
    }

    #[test]
    fn crlf_and_mixed_line_endings_map_accurately() {
        let text = "line1\r\n😀line2\nend\r\n";
        // "line1" (5) + "\r\n" (2) = 7 UTF-16 units -> "😀" starts at 7..9
        let emoji_bytes = cf_range_to_bytes(text, 7, 2).unwrap();
        assert_eq!(&text[emoji_bytes], "😀");

        // "line2" starts at UTF-16 9, len 5
        let line2_bytes = cf_range_to_bytes(text, 9, 5).unwrap();
        assert_eq!(&text[line2_bytes.clone()], "line2");
        assert_eq!(bytes_to_cf_range(text, line2_bytes), Ok((9, 5)));

        // "\r\n" itself is 2 UTF-16 units and 2 chars
        let crlf_bytes = cf_range_to_bytes(text, 5, 2).unwrap();
        assert_eq!(&text[crlf_bytes], "\r\n");
        assert_eq!(utf16_range_to_chars(text, 5..7), Ok(5..7));

        // Selection crossing CRLF into "😀line2"
        let across = cf_range_to_bytes(text, 4, 10).unwrap();
        assert_eq!(&text[across], "1\r\n😀line2");

        // Final "end" after "\n" (UTF-16 15..18)
        let end_bytes = cf_range_to_bytes(text, 15, 3).unwrap();
        assert_eq!(&text[end_bytes], "end");
    }

    #[test]
    fn object_replacement_and_bmp_multibyte_characters_count_one_utf16_unit() {
        let text = "€\u{fffc}中";
        assert_eq!(text.len(), 9); // 3 + 3 + 3 UTF-8 bytes
        assert_eq!(utf16_len(text), 3);
        assert_eq!(utf16_to_byte(text, 1), Ok(3));
        assert_eq!(utf16_to_byte(text, 2), Ok(6));
        assert_eq!(utf16_to_byte(text, 3), Ok(9));
        assert_eq!(utf16_to_char(text, 2), Ok(2));
        assert_eq!(char_to_utf16(text, 2), Ok(2));
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)]
    fn invalid_ranges_and_signed_edge_cases_fail_closed() {
        let text = "hi 😀";
        assert_eq!(cf_range_to_bytes(text, -1, 0), Err(OffsetError::Negative));
        assert_eq!(cf_range_to_bytes(text, 0, -1), Err(OffsetError::Negative));
        assert_eq!(
            cf_range_to_bytes(text, isize::MAX, 1),
            Err(OffsetError::Overflow)
        );
        assert_eq!(utf16_range_to_bytes(text, 3..1), Err(OffsetError::Reversed));
        assert_eq!(byte_range_to_utf16(text, 3..1), Err(OffsetError::Reversed));
        assert_eq!(utf16_range_to_chars(text, 2..1), Err(OffsetError::Reversed));
        assert_eq!(char_range_to_utf16(text, 2..1), Err(OffsetError::Reversed));
        assert_eq!(
            byte_range_to_utf16(text, 0..4),
            Err(OffsetError::NotCharBoundary)
        );
        assert_eq!(
            PlatformError::from(OffsetError::SplitSurrogate),
            PlatformError::InvalidRange
        );
    }

    #[test]
    fn round_trips_every_valid_boundary_of_mixed_corpus() {
        let corpus = "Plain\r\ncafe\u{0301} 😀 🇬🇧 👨‍👩‍👧‍👦 €\u{fffc}中\nEnd";
        let mut expected_utf16 = 0usize;
        for (char_idx, (byte_idx, ch)) in corpus.char_indices().enumerate() {
            assert_eq!(utf16_to_byte(corpus, expected_utf16), Ok(byte_idx));
            assert_eq!(byte_to_utf16(corpus, byte_idx), Ok(expected_utf16));
            assert_eq!(utf16_to_char(corpus, expected_utf16), Ok(char_idx));
            assert_eq!(char_to_utf16(corpus, char_idx), Ok(expected_utf16));
            if ch.len_utf16() == 2 {
                assert_eq!(
                    utf16_to_byte(corpus, expected_utf16 + 1),
                    Err(OffsetError::SplitSurrogate)
                );
                assert_eq!(
                    utf16_to_char(corpus, expected_utf16 + 1),
                    Err(OffsetError::SplitSurrogate)
                );
            }
            expected_utf16 += ch.len_utf16();
        }
        assert_eq!(utf16_len(corpus), expected_utf16);
        assert_eq!(utf16_to_byte(corpus, expected_utf16), Ok(corpus.len()));
        assert_eq!(byte_to_utf16(corpus, corpus.len()), Ok(expected_utf16));
        assert_eq!(
            utf16_to_char(corpus, expected_utf16),
            Ok(corpus.chars().count())
        );
        assert_eq!(
            char_to_utf16(corpus, corpus.chars().count()),
            Ok(expected_utf16)
        );
    }
}
