//! Chromium exposes block editors as a focused node with one U+FFFC per child.
//! Use each block's Text interface for real offsets and join the blocks for the core.

use std::{
    future::Future,
    ops::Range,
    sync::{Arc, Mutex},
    time::Duration,
};

use atspi_proxies::{Interface, common::object_ref::ObjectRefOwned, text::TextProxy};
use futures::future::try_join_all;
use gram_core::platform::{PlatformError, PlatformResult, TextSnapshot};

use super::{
    Atspi, Field, MAX_DESCEND_NODES, Role, State, field_position, read_range, select,
    text_selection, unavailable,
};
use crate::chromium::{self, CommitRequest, FieldPosition};

/// Keep large composers below the accessibility bus's outstanding request limit.
async fn query_blocks<'a, T, U, F>(
    blocks: &'a [T],
    mut query: impl FnMut(&'a T) -> F,
) -> PlatformResult<Vec<U>>
where
    F: Future<Output = PlatformResult<U>>,
{
    let mut results = Vec::with_capacity(blocks.len());
    for chunk in blocks.chunks(16) {
        results.extend(try_join_all(chunk.iter().map(&mut query)).await?);
    }
    Ok(results)
}

/// How often, and how far apart, gram reads again while the editor reports a selection
/// that no block holds.
const SELECTION_ATTEMPTS: u32 = 10;
const SELECTION_STEP: Duration = Duration::from_millis(20);

/// Read the position until the editor and its blocks agree about the selection. They are
/// read one after another, so a selection that is moving can show in only one of them. One
/// that stays that way, such as only the break between two paragraphs, is refused: reading
/// it as a bare caret would let Fix change text the user did not select.
async fn agreed_position<F>(mut read: impl FnMut() -> F) -> PlatformResult<FieldPosition>
where
    F: Future<Output = PlatformResult<Option<FieldPosition>>>,
{
    for attempt in 0..SELECTION_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(SELECTION_STEP).await;
        }
        if let Some(position) = read().await? {
            return Ok(position);
        }
    }
    Err(PlatformError::Changed)
}

impl Atspi {
    /// Recognize direct editable text blocks. The parent's placeholders describe structure
    /// here, unlike placeholders for links and inline objects inside a block.
    pub(super) async fn chromium_blocks(
        &self,
        root: &ObjectRefOwned,
        editor: &ObjectRefOwned,
    ) -> PlatformResult<Vec<ObjectRefOwned>> {
        let children = self
            .accessible(editor)
            .await?
            .get_children()
            .await
            .map_err(unavailable)?;
        if !(2..=MAX_DESCEND_NODES).contains(&children.len()) {
            return Ok(Vec::new());
        }
        let eligible = query_blocks(&children, |child| async {
            if child.is_null() || child.name() != root.name() {
                return Ok(false);
            }
            self.is_editable_block(child).await
        })
        .await?;
        if !eligible.into_iter().all(|editable| editable) {
            return Ok(Vec::new());
        }
        let text = self.text_for(editor).await?;
        let count = text.character_count().await.map_err(unavailable)?;
        if usize::try_from(count).ok() != Some(children.len()) {
            return Ok(Vec::new());
        }
        Ok(children)
    }

    async fn is_editable_block(&self, object: &ObjectRefOwned) -> PlatformResult<bool> {
        let node = self.accessible(object).await?;
        let role = node.get_role().await.map_err(unavailable)?;
        if !matches!(role, Role::Paragraph | Role::Section | Role::Heading) {
            return Ok(false);
        }
        let state = node.get_state().await.map_err(unavailable)?;
        Ok(state.contains(State::Editable)
            && !state.contains(State::ReadOnly)
            && node
                .get_interfaces()
                .await
                .map_err(unavailable)?
                .contains(Interface::Text))
    }

    pub(crate) async fn chromium_field<'a>(
        &'a self,
        field: &'a Field,
    ) -> PlatformResult<ChromiumField<'a>> {
        let editor = self.text(field).await?;
        if !field.blocks.is_empty() {
            let placeholder_text = read_range(&editor, 0..field.blocks.len()).await?;
            if !placeholder_text
                .chars()
                .eq(std::iter::repeat_n('\u{fffc}', field.blocks.len()))
            {
                return Err(PlatformError::Changed);
            }
        }
        let blocks = query_blocks(&field.blocks, |block| self.text_for(block)).await?;
        Ok(ChromiumField {
            atspi: self,
            field,
            editor,
            blocks,
            layout: Mutex::default(),
        })
    }
}

/// A plain Chromium field or one joined from several AT-SPI block nodes.
pub(crate) struct ChromiumField<'a> {
    atspi: &'a Atspi,
    field: &'a Field,
    editor: TextProxy<'a>,
    blocks: Vec<TextProxy<'a>>,
    /// Measuring asks every block for its length, so `position` measures and the
    /// reads of that snapshot or check share the result.
    layout: Mutex<Option<Arc<BlockLayout>>>,
}

impl ChromiumField<'_> {
    pub(crate) async fn verify_structure(&self) -> PlatformResult<()> {
        if !self.blocks.is_empty()
            && self
                .atspi
                .accessible(&self.field.object)
                .await?
                .get_children()
                .await
                .map_err(unavailable)?
                != self.field.blocks
        {
            return Err(PlatformError::Changed);
        }
        Ok(())
    }

    pub(crate) async fn snapshot(&self) -> PlatformResult<TextSnapshot> {
        self.verify_structure().await?;
        let snapshot = chromium::snapshot(self.position().await?, |range| self.read(range)).await?;
        self.verify_structure().await?;
        Ok(snapshot)
    }

    /// Read every block's length now, and keep it for the reads that follow.
    async fn measure(&self) -> PlatformResult<Arc<BlockLayout>> {
        let lengths = query_blocks(&self.blocks, |block| async {
            let count = block.character_count().await.map_err(unavailable)?;
            usize::try_from(count).map_err(|_| PlatformError::Changed)
        })
        .await?;
        let layout = Arc::new(BlockLayout::new(lengths));
        *self.measured() = Some(layout.clone());
        Ok(layout)
    }

    fn measured(&self) -> std::sync::MutexGuard<'_, Option<Arc<BlockLayout>>> {
        self.layout
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) async fn position(&self) -> PlatformResult<FieldPosition> {
        if self.blocks.is_empty() {
            return field_position(&self.editor).await;
        }
        agreed_position(|| self.block_position()).await
    }

    /// One reading of the blocks and the editor around them.
    async fn block_position(&self) -> PlatformResult<Option<FieldPosition>> {
        let layout = self.measure().await?;
        let positions = query_blocks(&self.blocks, |block| async {
            let (caret, selection) =
                futures::future::join(block.caret_offset(), text_selection(block)).await;
            Ok((caret.map_err(unavailable)?, selection?))
        })
        .await?;
        let editor_selected = text_selection(&self.editor)
            .await?
            .is_some_and(|(start, end)| start != end);
        layout.position(positions, editor_selected)
    }

    pub(crate) async fn read(&self, range: Range<usize>) -> PlatformResult<String> {
        if self.blocks.is_empty() {
            return read_range(&self.editor, range).await;
        }
        let known = self.measured().clone();
        let layout = match known {
            Some(layout) => layout,
            None => self.measure().await?,
        };
        let pieces = layout.pieces(range)?;
        let texts = query_blocks(&pieces, |piece| async {
            if piece.local.is_empty() {
                return Ok(String::new());
            }
            let text = read_range(&self.blocks[piece.block], piece.local.clone()).await?;
            if text.chars().count() != piece.local.len() {
                return Err(PlatformError::Changed);
            }
            Ok(text)
        })
        .await?;
        let mut joined = String::new();
        for (piece, text) in pieces.iter().zip(texts) {
            joined.push_str(&text);
            if piece.line_break {
                joined.push('\n');
            }
        }
        Ok(joined)
    }

    pub(crate) async fn select(&self, range: Range<usize>) -> PlatformResult<()> {
        if self.blocks.is_empty() {
            return select(&self.editor, range).await;
        }
        let layout = self.measure().await?;
        let (index, block) = layout.owner(&range)?;
        self.verify_structure().await?;
        if !self
            .atspi
            .is_editable_block(&self.field.blocks[index])
            .await?
        {
            return Err(PlatformError::Changed);
        }
        select(
            &self.blocks[index],
            range.start - block.start..range.end - block.start,
        )
        .await
    }

    /// The add-on can match one block against the input method's surrounding text,
    /// even when the accessibility text for that block has inline objects.
    /// The blocks are measured again here: this is the last look before the commit.
    pub(crate) async fn commit_request<'r>(
        &self,
        request: &CommitRequest<'r>,
    ) -> PlatformResult<CommitRequest<'r>> {
        if self.blocks.is_empty() {
            return Ok(CommitRequest {
                range: request.range.clone(),
                ..*request
            });
        }
        self.measure().await?.project(request)
    }
}

/// The part of one block that a read of the joined field covers.
#[derive(Debug, PartialEq)]
struct Piece {
    block: usize,
    /// Characters within the block.
    local: Range<usize>,
    /// The read also covers the line break that follows the block.
    line_break: bool,
}

struct BlockLayout {
    blocks: Vec<Range<usize>>,
    count: usize,
}

impl BlockLayout {
    fn new(lengths: Vec<usize>) -> Self {
        let mut count = 0;
        let blocks = lengths
            .into_iter()
            .enumerate()
            .map(|(index, len)| {
                let start = count + usize::from(index > 0);
                count = start + len;
                start..count
            })
            .collect();
        Self { blocks, count }
    }

    fn pieces(&self, range: Range<usize>) -> PlatformResult<Vec<Piece>> {
        if range.start > range.end || range.end > self.count {
            return Err(PlatformError::Changed);
        }
        Ok(self
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(index, block)| {
                let start = range.start.clamp(block.start, block.end);
                let end = range.end.clamp(block.start, block.end);
                let line_break = index + 1 < self.blocks.len() && range.contains(&block.end);
                (start < end || line_break).then(|| Piece {
                    block: index,
                    local: start - block.start..end - block.start,
                    line_break,
                })
            })
            .collect())
    }

    /// Turn a commit on the joined field into one on the block that owns the edit,
    /// with the part of the expected text that lies in that block.
    fn project<'r>(&self, request: &CommitRequest<'r>) -> PlatformResult<CommitRequest<'r>> {
        if request.count != self.count {
            return Err(PlatformError::Changed);
        }
        if request.replacement.contains(['\n', '\u{fffc}']) {
            return Err(PlatformError::Unsupported);
        }
        let (_, block) = self.owner(&request.range)?;
        let window_start = block.start.max(request.start);
        let window_end = block
            .end
            .min(request.start + request.expected.chars().count());
        if window_start > request.range.start || window_end < request.range.end {
            return Err(PlatformError::Changed);
        }
        let byte = |offset: usize| {
            request
                .expected
                .char_indices()
                .nth(offset - request.start)
                .map_or(request.expected.len(), |(byte, _)| byte)
        };
        Ok(CommitRequest {
            range: request.range.start - block.start..request.range.end - block.start,
            count: block.len(),
            start: window_start - block.start,
            expected: &request.expected[byte(window_start)..byte(window_end)],
            ..*request
        })
    }

    fn owner(&self, range: &Range<usize>) -> PlatformResult<(usize, &Range<usize>)> {
        self.blocks
            .iter()
            .enumerate()
            .find(|(_, block)| block.start <= range.start && range.end <= block.end)
            .ok_or(PlatformError::Unsupported)
    }

    /// The field's caret and selection from each block's own. `editor_selected` says that
    /// the editor around the blocks reports a selection. `None` means it does but no
    /// block holds any of it.
    fn position(
        &self,
        positions: Vec<(i32, Option<(i32, i32)>)>,
        editor_selected: bool,
    ) -> PlatformResult<Option<FieldPosition>> {
        let mut caret = None;
        let mut selection: Option<Range<usize>> = None;
        for (block, (offset, selected)) in self.blocks.iter().zip(positions) {
            let global = |offset| {
                usize::try_from(offset)
                    .ok()
                    .filter(|value| *value <= block.len())
                    .map(|local| block.start + local)
                    .ok_or(PlatformError::Changed)
            };
            if offset >= 0 && caret.replace(global(offset)?).is_some() {
                return Err(PlatformError::Changed);
            }
            if let Some((a, b)) = selected {
                let start = global(a.min(b))?;
                let end = global(a.max(b))?;
                match &mut selection {
                    Some(span) => span.end = end,
                    None => selection = Some(start..end),
                }
            }
        }
        let selection = selection.filter(|span| !span.is_empty());
        if editor_selected && selection.is_none() {
            return Ok(None);
        }
        Ok(Some(FieldPosition {
            count: self.count,
            caret: caret.ok_or(PlatformError::Changed)?,
            selection,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "teh dog", an empty paragraph, then "and recieve it":
    /// blocks 0..7, 8..8 and 9..23 of the joined field.
    fn three_blocks() -> BlockLayout {
        BlockLayout::new(vec![7, 0, 14])
    }

    const JOINED: &str = "teh dog\n\nand recieve it";

    fn request<'a>(
        range: Range<usize>,
        start: usize,
        expected: &'a str,
        replacement: &'a str,
    ) -> CommitRequest<'a> {
        CommitRequest {
            token: 3,
            min_revision: 4,
            count: 23,
            start,
            range,
            expected,
            replacement,
        }
    }

    /// The projected range, block length, window start and window text.
    fn projected(
        layout: &BlockLayout,
        request: &CommitRequest<'_>,
    ) -> PlatformResult<(Range<usize>, usize, usize, String)> {
        layout
            .project(request)
            .map(|block| (block.range, block.count, block.start, block.expected.into()))
    }

    #[test]
    fn blocks_are_joined_with_one_line_break_even_when_one_is_empty() {
        let layout = three_blocks();
        assert_eq!(layout.blocks, [0..7, 8..8, 9..23]);
        assert_eq!(layout.count, 23);
        assert_eq!(layout.count, JOINED.chars().count());
    }

    #[test]
    fn a_read_takes_each_blocks_part_and_the_line_breaks_between() {
        let piece = |block, local, line_break| Piece {
            block,
            local,
            line_break,
        };
        let layout = three_blocks();
        assert_eq!(
            layout.pieces(4..12),
            Ok(vec![
                piece(0, 4..7, true),
                piece(1, 0..0, true),
                piece(2, 0..3, false),
            ])
        );
        assert_eq!(layout.pieces(7..8), Ok(vec![piece(0, 7..7, true)]));
        assert_eq!(layout.pieces(9..23), Ok(vec![piece(2, 0..14, false)]));
        assert_eq!(layout.pieces(7..7), Ok(Vec::new()));
        assert_eq!(layout.pieces(9..24), Err(PlatformError::Changed));
    }

    #[test]
    fn a_caret_in_the_last_block_is_counted_from_the_start_of_the_field() {
        let position = three_blocks()
            .position(vec![(-1, None), (-1, None), (5, None)], false)
            .unwrap()
            .unwrap();
        assert_eq!(position.count, 23);
        assert_eq!(position.caret, 14);
        assert_eq!(position.selection, None);
    }

    #[test]
    fn a_selection_across_blocks_is_one_span_of_the_field() {
        let position = three_blocks()
            .position(
                vec![(-1, Some((4, 7))), (-1, Some((0, 0))), (3, Some((0, 3)))],
                true,
            )
            .unwrap()
            .unwrap();
        assert_eq!(position.selection, Some(4..12));
        assert_eq!(position.caret, 12);
    }

    #[test]
    fn two_blocks_reporting_a_caret_mean_the_field_is_changing() {
        let position = three_blocks().position(vec![(2, None), (-1, None), (5, None)], false);
        assert_eq!(position.err(), Some(PlatformError::Changed));
    }

    #[test]
    fn a_selection_that_only_the_editor_reports_is_not_read_as_a_caret() {
        let layout = three_blocks();
        // No block reports a selection, or only an empty one.
        for positions in [
            vec![(7, None), (-1, None), (-1, None)],
            vec![(7, Some((7, 7))), (-1, None), (-1, None)],
        ] {
            assert!(
                matches!(layout.position(positions.clone(), true), Ok(None)),
                "{positions:?}"
            );
            let caret = layout.position(positions, false).unwrap().unwrap();
            assert_eq!((caret.caret, caret.selection), (7, None));
        }
    }

    /// A reading of a three block field, with the editor's selection held by a block
    /// or by none.
    fn reading(held: bool) -> PlatformResult<Option<FieldPosition>> {
        let selected = held.then_some((0, 3));
        three_blocks().position(vec![(3, selected), (-1, None), (-1, None)], true)
    }

    #[tokio::test]
    async fn a_selection_that_stays_in_no_block_refuses_the_field() {
        let mut reads = 0;
        let position = agreed_position(|| {
            reads += 1;
            std::future::ready(reading(false))
        })
        .await;
        assert_eq!(position.err(), Some(PlatformError::Changed));
        assert_eq!(reads, SELECTION_ATTEMPTS);
    }

    #[tokio::test]
    async fn a_selection_that_is_still_moving_is_read_again() {
        let mut reads = 0;
        let position = agreed_position(|| {
            reads += 1;
            std::future::ready(reading(reads == 3))
        })
        .await
        .unwrap();
        assert_eq!(position.selection, Some(0..3));
        assert_eq!(reads, 3);
    }

    #[test]
    fn an_insertion_goes_to_the_block_on_its_side_of_the_line_break() {
        let layout = three_blocks();
        assert_eq!(
            projected(&layout, &request(7..7, 0, JOINED, "s")),
            Ok((7..7, 7, 0, "teh dog".into()))
        );
        assert_eq!(
            projected(&layout, &request(8..8, 0, JOINED, "s")),
            Ok((0..0, 0, 0, String::new()))
        );
        assert_eq!(
            projected(&layout, &request(9..9, 0, JOINED, "s")),
            Ok((0..0, 14, 0, "and recieve it".into()))
        );
    }

    #[test]
    fn an_edit_in_a_later_block_is_moved_to_that_blocks_offsets() {
        let block = three_blocks()
            .project(&request(13..20, 0, JOINED, "receive"))
            .unwrap();
        assert_eq!(block.range, 4..11);
        assert_eq!(&block.expected[4..11], "recieve");
        assert_eq!(
            (block.token, block.min_revision, block.replacement),
            (3, 4, "receive")
        );
    }

    #[test]
    fn an_edit_across_blocks_or_adding_a_line_break_is_unsupported() {
        let layout = three_blocks();
        for (range, replacement) in [(4..11, "x"), (7..8, ""), (0..3, "the\n")] {
            assert_eq!(
                projected(&layout, &request(range.clone(), 0, JOINED, replacement)),
                Err(PlatformError::Unsupported),
                "{range:?} -> {replacement:?}"
            );
        }
    }

    #[test]
    fn an_edit_on_a_field_whose_length_changed_is_refused() {
        let mut stale = request(0..3, 0, JOINED, "the");
        stale.count = 22;
        assert_eq!(
            projected(&three_blocks(), &stale),
            Err(PlatformError::Changed)
        );
    }

    #[test]
    fn a_clipped_window_is_cut_at_character_boundaries() {
        // Blocks "café 😀 teh" and "naïve 😀 dog"; the window starts at "fé" and
        // ends inside the second block.
        let layout = BlockLayout::new(vec![10, 11]);
        let window = "fé 😀 teh\nnaïve 😀 do";
        let mut first = request(7..10, 2, window, "the");
        first.count = 22;
        assert_eq!(
            projected(&layout, &first),
            Ok((7..10, 10, 2, "fé 😀 teh".into()))
        );
        let mut second = request(19..21, 2, window, "Do");
        second.count = 22;
        assert_eq!(
            projected(&layout, &second),
            Ok((8..10, 11, 0, "naïve 😀 do".into()))
        );
        // The window does not reach the end of this edit.
        let mut outside = request(19..22, 2, window, "Dog");
        outside.count = 22;
        assert_eq!(projected(&layout, &outside), Err(PlatformError::Changed));
    }
}
