use std::ops::Range;

use crate::Correction;

struct Change {
    original: Range<usize>,
    current: Range<usize>,
}

/// Tracks edits through multiple tagger passes. A later edit to an already
/// changed token becomes part of that Correction. Other edits stay independent.
pub(super) struct Projection {
    text: String,
    changes: Vec<Change>,
}

impl Projection {
    pub(super) fn new(original: &str) -> Self {
        Self {
            text: original.to_owned(),
            changes: Vec::new(),
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn replace(&mut self, edit: Correction) {
        let empty = edit.range.is_empty();
        let first = self.changes.partition_point(|change| {
            change.current.end < edit.range.start
                || (change.current.end == edit.range.start
                    && !(change.current.is_empty() || empty && change.original.is_empty()))
        });
        let last = first
            + self.changes[first..].partition_point(|change| {
                change.current.start < edit.range.end
                    || (change.current.start == edit.range.end
                        && (change.current.is_empty() || empty && change.original.is_empty()))
            });

        let start = if first < last {
            edit.range.start.min(self.changes[first].current.start)
        } else {
            edit.range.start
        };
        let end = if first < last {
            edit.range.end.max(self.changes[last - 1].current.end)
        } else {
            edit.range.end
        };
        let original_start = self.original_offset(start, first);
        let original_end = self.original_offset(end, last);
        let removed = edit.range.len();
        let added = edit.replacement.len();
        self.text.replace_range(edit.range, &edit.replacement);
        let current_end = end - removed + added;
        for change in &mut self.changes[last..] {
            change.current.start = change.current.start - removed + added;
            change.current.end = change.current.end - removed + added;
        }
        self.changes.splice(
            first..last,
            [Change {
                original: original_start..original_end,
                current: start..current_end,
            }],
        );
    }

    fn original_offset(&self, offset: usize, before: usize) -> usize {
        if let Some(previous) = before.checked_sub(1).map(|i| &self.changes[i]) {
            previous.original.end + (offset - previous.current.end)
        } else {
            offset
        }
    }

    pub(super) fn finish(self, original: &str) -> Vec<Correction> {
        self.changes
            .into_iter()
            .filter_map(|change| {
                let replacement = &self.text[change.current];
                (original[change.original.clone()] != *replacement)
                    .then(|| Correction::new(change.original, replacement))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_changes_coalesce_only_where_their_ranges_depend_on_prior_edits() {
        let original = "élan redy was";
        let mut projection = Projection::new(original);
        projection.replace(Correction::new(12..14, "ere"));
        projection.replace(Correction::new(6..10, "ready"));
        projection.replace(Correction::new(7..8, "E"));
        projection.replace(Correction::new(11..11, ","));
        assert_eq!(
            projection.finish(original),
            vec![
                Correction::new(6..10, "rEady"),
                Correction::new(10..10, ","),
                Correction::new(12..14, "ere"),
            ]
        );
    }

    #[test]
    fn replacing_across_an_earlier_deletion_keeps_the_deleted_source_range() {
        let original = "a a hour";
        let mut projection = Projection::new(original);
        projection.replace(Correction::new(1..3, ""));
        projection.replace(Correction::new(0..1, "an"));
        assert_eq!(projection.text(), "an hour");
        assert_eq!(
            projection.finish(original),
            vec![Correction::new(0..3, "an")]
        );
    }
}
